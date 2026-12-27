use anyhow::Result;
use serde_json::{Map, Value};
use std::{io::Write, path::PathBuf};

const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

const EVENTS: &[&str] = &[
    "message_start",
    "message_delta",
    "message_stop",
    "response.completed",
    "response.failed",
    "response.incomplete",
    "error",
];

const USAGE_COUNTERS: &[&str] = &[
    "input_tokens",
    "output_tokens",
    "total_tokens",
    "prompt_tokens",
    "completion_tokens",
    "cached_tokens",
    "cache_write_tokens",
    "cache_creation_input_tokens",
    "cache_read_input_tokens",
    "reasoning_tokens",
    "promptTokenCount",
    "cachedContentTokenCount",
    "candidatesTokenCount",
    "thoughtsTokenCount",
    "toolUsePromptTokenCount",
    "totalTokenCount",
];

const USAGE_DETAILS: &[&str] = &[
    "input_tokens_details",
    "output_tokens_details",
    "prompt_tokens_details",
    "completion_tokens_details",
];

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Json,
    Sse,
}

pub(crate) fn destination() -> Option<PathBuf> {
    std::env::var_os("EMBER_CAPTURE_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn save(directory: PathBuf, format: Format, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_CAPTURE_BYTES {
        return Ok(());
    }
    let (sanitized, suffix) = match format {
        Format::Json => {
            let mut value = serde_json::from_slice(bytes)?;
            redact_json_value(&mut value);
            (serde_json::to_vec_pretty(&value)?, ".json")
        }
        Format::Sse => (redact_sse(std::str::from_utf8(bytes)?).into_bytes(), ".sse"),
    };
    if sanitized.is_empty() {
        return Ok(());
    }

    std::fs::create_dir_all(&directory)?;
    let prefix = format!("ember-{}-", crate::util::now_unix_ms());
    let mut capture = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(suffix)
        .tempfile_in(directory)?;
    capture.write_all(&sanitized)?;
    capture.as_file().sync_all()?;
    capture.keep()?;
    Ok(())
}

fn safe_usage(value: &Value, allow_details: bool) -> Value {
    let mut safe = Map::new();
    if let Some(fields) = value.as_object() {
        for (key, value) in fields {
            if USAGE_COUNTERS.contains(&key.as_str()) && value.is_u64() {
                safe.insert(key.clone(), value.clone());
            } else if allow_details && USAGE_DETAILS.contains(&key.as_str()) {
                safe.insert(key.clone(), safe_usage(value, false));
            }
        }
    }
    Value::Object(safe)
}

fn safe_response(value: &Value, allow_wrapper: bool) -> Value {
    let mut safe = Map::new();
    for key in ["usage", "usageMetadata"] {
        if let Some(value) = value.get(key).filter(|value| value.is_object()) {
            safe.insert(key.to_string(), safe_usage(value, true));
        }
    }
    if let Some(kind) = value
        .get("type")
        .and_then(Value::as_str)
        .filter(|kind| EVENTS.contains(kind))
    {
        safe.insert("type".into(), Value::String(kind.to_owned()));
    }
    if allow_wrapper {
        for key in ["message", "response"] {
            if let Some(wrapper) = value.get(key).filter(|value| value.is_object()) {
                let wrapper = safe_response(wrapper, false);
                if wrapper.as_object().is_some_and(|fields| !fields.is_empty()) {
                    safe.insert(key.to_string(), wrapper);
                }
            }
        }
    }
    Value::Object(safe)
}

/// Retain recognized usage counters and completion metadata only.
pub fn redact_json_value(value: &mut Value) {
    *value = safe_response(value, true);
}

/// Export SSE usage frames without copying arbitrary event names, payloads, or comments.
pub fn redact_sse(raw: &str) -> String {
    let mut output = String::new();
    let mut event = None;
    let mut data = String::new();
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n').chain(std::iter::once("")) {
        if line.is_empty() {
            let mut frame = None;
            if data.trim() == "[DONE]" {
                frame = Some("[DONE]".to_string());
            } else if let Ok(mut value) = serde_json::from_str::<Value>(&data) {
                redact_json_value(&mut value);
                if event.is_some() || value.as_object().is_some_and(|fields| !fields.is_empty()) {
                    frame = Some(value.to_string());
                }
            }
            if let Some(frame) = frame {
                if let Some(event) = event {
                    output.push_str("event: ");
                    output.push_str(event);
                    output.push('\n');
                }
                output.push_str("data: ");
                output.push_str(&frame);
                output.push_str("\n\n");
            }
            event = None;
            data.clear();
        } else if let Some(name) = line.strip_prefix("event:") {
            let name = name.trim_start();
            event = EVENTS.contains(&name).then_some(name);
        } else if let Some(content) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(content.strip_prefix(' ').unwrap_or(content));
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn captures_only_allowlisted_metrics_and_completion() {
        let data = json!({"type": "response.completed", "response": {
            "model": "private model name",
            "output": [{"arguments": "secret arguments"}],
            "usage": {"input_tokens": 843, "output_tokens": 25, "unknown": 15,
                "input_tokens_details": {"cached_tokens": 128, "note": "secret note"}}
        }});
        let raw = format!(": secret comment\n\nevent: secret-event\ndata: secret malformed payload\n\nevent: response.completed\r\ndata: {data}\r\n\r\n");
        assert_eq!(
            redact_sse(&raw),
            "event: response.completed\ndata: {\"response\":{\"usage\":{\"input_tokens\":843,\"input_tokens_details\":{\"cached_tokens\":128},\"output_tokens\":25}},\"type\":\"response.completed\"}\n\n"
        );
    }
}
