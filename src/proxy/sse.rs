use crate::providers::usage::{merge, Usage};
use crate::providers::Provider;
use axum::body::Bytes;
use futures::{Stream, StreamExt};
use memchr::{memchr2, memmem};
use std::future::Future;
use std::io;
use std::sync::Arc;

const MAX_EVENT_BYTES: usize = 256 * 1024;
const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

#[derive(Default)]
struct Observer {
    usage: Option<Usage>,
    assembled_text: Option<String>,
    line: Vec<u8>,
    event: Vec<u8>,
    data: Vec<u8>,
    has_data_field: bool,
    line_overflowed: bool,
    skip_event: bool,
    skip_lf: bool,
    saw_data: bool,
    complete: bool,
    failed: bool,
}

impl Observer {
    fn observe(&mut self, mut chunk: &[u8], provider: &dyn Provider) {
        if self.assembled_text.is_none()
            && self.line.is_empty()
            && !self.has_data_field
            && self.event.is_empty()
            && !self.skip_event
            && !self.skip_lf
            && (chunk.ends_with(b"\n\n") || chunk.ends_with(b"\r\n\r\n"))
            && [
                b"usage".as_slice(),
                b"message_stop",
                b"[DONE]",
                b"response.",
                b"error",
            ]
            .iter()
            .all(|marker| memmem::find(chunk, marker).is_none())
        {
            self.saw_data |= memmem::find(chunk, b"data:").is_some();
            return;
        }

        while !chunk.is_empty() {
            if std::mem::take(&mut self.skip_lf) && chunk[0] == b'\n' {
                chunk = &chunk[1..];
                if chunk.is_empty() {
                    break;
                }
            }
            let end = memchr2(b'\r', b'\n', chunk);
            let tail = &chunk[..end.unwrap_or(chunk.len())];
            if tail.len() > MAX_EVENT_BYTES.saturating_sub(self.line.len()) {
                self.skip_event = true;
                self.line_overflowed = true;
                self.line.clear();
            } else if !self.line_overflowed {
                self.line.extend_from_slice(tail);
            }
            let Some(end) = end else { break };
            self.finish_line(provider);
            self.line.clear();
            self.skip_lf = chunk[end] == b'\r';
            chunk = &chunk[end + 1..];
        }
    }

    fn finish_line(&mut self, provider: &dyn Provider) {
        if std::mem::take(&mut self.line_overflowed) {
            return;
        }
        if self.line.is_empty() {
            if !self.skip_event {
                self.finish_event(provider);
            }
            self.skip_event = false;
            self.event.clear();
            self.data.clear();
            self.has_data_field = false;
            return;
        }
        if self.skip_event {
            return;
        }
        if let Some(event) = self.line.strip_prefix(b"event:") {
            self.event.clear();
            self.event.extend_from_slice(strip_optional_space(event));
        } else if let Some(data) = self.line.strip_prefix(b"data:") {
            if data.len().saturating_add(1) > MAX_EVENT_BYTES.saturating_sub(self.data.len()) {
                self.skip_event = true;
                return;
            }
            if self.has_data_field {
                self.data.push(b'\n');
            }
            self.has_data_field = true;
            self.data.extend_from_slice(strip_optional_space(data));
        }
    }

    fn finish_event(&mut self, provider: &dyn Provider) {
        if self.data.is_empty() {
            return;
        }
        self.saw_data = true;
        let event = std::str::from_utf8(&self.event).unwrap_or_default();
        let data = std::str::from_utf8(&self.data).unwrap_or_default();
        if provider.is_stream_end(event, data.trim()) || event == "response.completed" {
            self.complete = true;
        }
        if matches!(event, "error" | "response.failed" | "response.incomplete") {
            self.failed = true;
        }
        if !(self.assembled_text.is_some()
            || (!event.is_empty() && provider.usage_event_names().contains(&event))
            || data.contains("usage")
            || data.contains("\"error\"")
            || [
                "response.completed",
                "response.failed",
                "response.incomplete",
            ]
            .iter()
            .any(|kind| data.contains(kind)))
        {
            return;
        }
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(data) {
            match json.get("type").and_then(|v| v.as_str()) {
                Some("response.completed") => self.complete = true,
                Some("error" | "response.failed" | "response.incomplete") => self.failed = true,
                _ => {}
            }
            self.failed |= json.get("error").is_some_and(|value| !value.is_null());
            if let Some(partial) = provider.parse_usage(&json) {
                merge(self.usage.get_or_insert_with(Usage::default), partial);
            }
            if let Some(acc) = &mut self.assembled_text {
                if acc.len() < MAX_CAPTURE_BYTES {
                    if let Some(delta) = extract_sse_text_delta(provider.name(), &json) {
                        let remaining = MAX_CAPTURE_BYTES - acc.len();
                        if delta.len() <= remaining {
                            acc.push_str(delta);
                        }
                    }
                }
            }
        }
    }
}

fn extract_sse_text_delta<'a>(provider_name: &str, v: &'a serde_json::Value) -> Option<&'a str> {
    match provider_name {
        "anthropic" => v
            .get("delta")
            .and_then(|d| d.get("text"))
            .and_then(serde_json::Value::as_str),
        "gemini" => v
            .get("candidates")
            .and_then(serde_json::Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(serde_json::Value::as_array)
            .and_then(|p| p.first())
            .and_then(|p| p.get("text"))
            .and_then(serde_json::Value::as_str),
        _ => v
            .get("choices")
            .and_then(serde_json::Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("delta"))
            .and_then(|d| d.get("content"))
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                if v.get("type").and_then(serde_json::Value::as_str)
                    == Some("response.output_text.delta")
                {
                    v.get("delta").and_then(serde_json::Value::as_str)
                } else {
                    None
                }
            }),
    }
}

fn strip_optional_space(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b" ").unwrap_or(bytes)
}

/// Forward provider bytes with backpressure from the HTTP response body.
#[cfg(test)]
pub(crate) fn relay<F>(
    upstream: impl Stream<Item = reqwest::Result<Bytes>> + Send + 'static,
    provider: Arc<dyn Provider>,
    capture: bool,
    on_complete: impl FnOnce(Option<Usage>, Option<Vec<u8>>) -> F + Send + 'static,
) -> impl Stream<Item = io::Result<Bytes>> + Send
where
    F: Future<Output = io::Result<()>> + Send,
{
    relay_with_text(
        upstream,
        provider,
        capture,
        false,
        move |usage, captured, _| on_complete(usage, captured),
    )
}

/// Forward provider bytes and optionally assemble streamed text deltas for response caching.
pub(crate) fn relay_with_text<F>(
    upstream: impl Stream<Item = reqwest::Result<Bytes>> + Send + 'static,
    provider: Arc<dyn Provider>,
    capture: bool,
    assemble_text: bool,
    on_complete: impl FnOnce(Option<Usage>, Option<Vec<u8>>, Option<String>) -> F + Send + 'static,
) -> impl Stream<Item = io::Result<Bytes>> + Send
where
    F: Future<Output = io::Result<()>> + Send,
{
    async_stream::try_stream! {
        let mut completion = Completion::default();
        let mut observer = Observer::default();
        if assemble_text {
            observer.assembled_text = Some(String::new());
        }
        let mut captured = capture.then(Vec::new);
        let mut on_complete = Some(on_complete);
        let mut upstream = std::pin::pin!(upstream);
        while let Some(chunk) = upstream.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    completion.mark("upstream read failed");
                    Err(io::Error::other(error))?
                }
            };
            observer.observe(&chunk, provider.as_ref());
            if let Some(buffer) = &mut captured {
                if chunk.len() <= MAX_CAPTURE_BYTES.saturating_sub(buffer.len()) {
                    buffer.extend_from_slice(&chunk);
                } else {
                    captured = None;
                }
            }
            if observer.complete && !observer.failed {
                if let Some(finish) = on_complete.take() {
                    finish(observer.usage, captured.take(), observer.assembled_text.take()).await?;
                    completion.mark("completed");
                }
            }
            yield chunk;
        }
        if let Some(finish) = on_complete {
            if observer.failed {
                completion.mark("provider reported a stream error");
            } else if provider.name() == "gemini" && observer.saw_data {
                finish(observer.usage, captured, observer.assembled_text.take()).await?;
                completion.mark("completed");
            } else {
                completion.mark("upstream ended before completion");
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "upstream SSE ended before completion"))?;
            }
        }
    }
}

#[derive(Default)]
struct Completion(Option<&'static str>);

impl Completion {
    fn mark(&mut self, outcome: &'static str) {
        self.0 = Some(outcome);
    }
}

impl Drop for Completion {
    fn drop(&mut self) {
        match self.0 {
            Some("completed") => {}
            outcome => tracing::debug!(
                outcome = outcome.unwrap_or("downstream disconnected"),
                "proxy stream did not complete"
            ),
        }
    }
}

/// Forward raw SSE bytes to a synchronous consumer and extract observed usage.
pub async fn forward_sse(
    mut upstream: impl Stream<Item = reqwest::Result<Bytes>> + Unpin + Send + 'static,
    mut forward: impl FnMut(Bytes) -> Result<(), axum::Error> + Send + 'static,
    provider: &dyn Provider,
) -> Usage {
    let mut observer = Observer::default();
    while let Some(Ok(chunk)) = upstream.next().await {
        observer.observe(&chunk, provider);
        if forward(chunk).is_err() {
            break;
        }
    }
    observer.usage.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::anthropic::AnthropicProvider;

    #[tokio::test]
    async fn observes_split_and_multiline_events_without_changing_bytes() {
        let input = [
            &b"event: message_start\r"[..],
            &b"\ndata: {\"message\":\r\ndata: {\"usage\":{\"input_tokens\":17}}}\r\n\r\n"[..],
            &b"event: message_stop\r\ndata: {}\r\n\r\n: trailing comment\r\n"[..],
        ];
        let provider: Arc<dyn Provider> =
            Arc::new(AnthropicProvider::new("https://example.invalid".into()));
        let stream =
            futures::stream::iter(input.into_iter().map(|bytes| Ok(Bytes::from_static(bytes))));
        let (usage_tx, usage_rx) = tokio::sync::oneshot::channel();
        let output = relay(stream, provider, false, |usage, _| async move {
            usage_tx.send(usage).unwrap();
            Ok(())
        });
        let collected = output.collect::<Vec<_>>().await;
        let output = collected
            .into_iter()
            .flat_map(Result::unwrap)
            .collect::<Vec<_>>();
        assert_eq!(output, input.concat());
        assert_eq!(usage_rx.await.unwrap().unwrap().input_tokens, 17);
    }
}
