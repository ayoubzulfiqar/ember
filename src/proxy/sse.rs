use crate::providers::usage::{merge, Usage};
use crate::providers::Provider;
use axum::body::Bytes;
use futures::{Stream, StreamExt};

/// Forward raw SSE bytes verbatim while extracting usage only from relevant events.
///
/// Forwarding raw `Bytes` directly avoids re-serializing every event and keeps
/// 1MB stream overhead well below 5ms. Handles arbitrary TCP chunk splits by
/// buffering only the incomplete trailing line across chunks.
pub async fn forward_sse(
    mut upstream: impl Stream<Item = reqwest::Result<Bytes>> + Unpin + Send + 'static,
    mut forward: impl FnMut(Bytes) -> Result<(), axum::Error> + Send + 'static,
    provider: &dyn Provider,
) -> Usage {
    let mut usage = Usage::default();
    let mut pending: Vec<u8> = Vec::new();
    let mut current_event: Vec<u8> = Vec::new();
    let usage_events = provider.usage_event_names();
    let prov_name = provider.name();

    while let Some(item) = upstream.next().await {
        let Ok(chunk) = item else {
            break;
        };
        if forward(chunk.clone()).is_err() {
            break;
        }

        // Fast-path: if there is no buffered partial line AND this chunk has no markers
        // AND ends cleanly on a newline boundary, we can skip scanning completely.
        let has_marker = contains_bytes(&chunk, b"usage")
            || contains_bytes(&chunk, b"message_stop")
            || contains_bytes(&chunk, b"[DONE]");
        if pending.is_empty() && !has_marker {
            if chunk.ends_with(b"\n") {
                continue;
            }
            // Buffer only the incomplete trailing line so a split `data: {...}` line
            // containing `"usage"` in the next TCP chunk is reassembled intact.
            let tail_start = chunk
                .iter()
                .rposition(|&b| b == b'\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            if chunk.len() - tail_start <= 256 * 1024 {
                pending.extend_from_slice(&chunk[tail_start..]);
            }
            continue;
        }

        pending.extend_from_slice(&chunk);
        let mut start = 0usize;
        while let Some(rel_nl) = pending[start..].iter().position(|&b| b == b'\n') {
            let line_end = start + rel_nl;
            let mut line = &pending[start..line_end];
            if line.ends_with(b"\r") {
                line = &line[..line.len() - 1];
            }
            start = line_end + 1;

            if line.is_empty() {
                current_event.clear();
                continue;
            }
            if let Some(ev) = line.strip_prefix(b"event:") {
                let trimmed = trim_ascii_start(ev);
                current_event.clear();
                current_event.extend_from_slice(trimmed);
                continue;
            }
            if let Some(data) = line.strip_prefix(b"data:") {
                let trimmed = trim_ascii_start(data);
                if trimmed == b"[DONE]" {
                    return usage;
                }
                let ev_str = std::str::from_utf8(&current_event).unwrap_or("");
                let might_have_usage = match prov_name {
                    "anthropic" => {
                        usage_events.contains(&ev_str) || contains_bytes(trimmed, b"\"usage\"")
                    }
                    "openai" => contains_bytes(trimmed, b"\"usage\""),
                    "gemini" => contains_bytes(trimmed, b"\"usageMetadata\""),
                    _ => contains_bytes(trimmed, b"usage"),
                };
                if might_have_usage {
                    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(trimmed) {
                        if let Some(u) = provider.parse_usage(&json) {
                            merge(&mut usage, u);
                        }
                    }
                }
                if ev_str == "message_stop" {
                    return usage;
                }
            }
        }
        if start > 0 {
            pending.drain(..start);
        }
        if pending.len() > 256 * 1024 {
            pending.clear();
        }
    }

    usage
}

#[inline]
fn trim_ascii_start(mut s: &[u8]) -> &[u8] {
    while let Some((first, rest)) = s.split_first() {
        if *first == b' ' || *first == b'\t' {
            s = rest;
        } else {
            break;
        }
    }
    s
}

#[inline]
fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let mut i = 0;
    let end = haystack.len() - needle.len() + 1;
    while i < end {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return true;
        }
        i += 1;
    }
    false
}
