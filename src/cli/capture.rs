use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

/// Redact prompt/message content from a captured `.json` or `.sse` file while preserving
/// token usage, model identifiers, and structural metadata.
pub fn redact(path: &Path) -> Result<()> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read capture file {}", path.display()))?;
    let is_sse = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("sse"))
        .unwrap_or(false)
        || raw.starts_with("event:")
        || raw.starts_with("data:");

    if is_sse {
        print!("{}", redact_sse(&raw));
    } else {
        let mut val: Value = serde_json::from_str(&raw).context("invalid JSON capture file")?;
        redact_json_value(&mut val);
        println!("{}", serde_json::to_string_pretty(&val)?);
    }
    Ok(())
}

pub fn redact_sse(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("data:") {
            let trimmed = rest.trim();
            if trimmed == "[DONE]" {
                out.push_str("data: [DONE]\n");
                continue;
            }
            if let Ok(mut val) = serde_json::from_str::<Value>(trimmed) {
                redact_json_value(&mut val);
                if let Ok(s) = serde_json::to_string(&val) {
                    out.push_str("data: ");
                    out.push_str(&s);
                    out.push('\n');
                    continue;
                }
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub fn redact_json_value(v: &mut Value) {
    match v {
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if k == "text" || k == "thinking" || k == "partial_json" || k == "input_json_delta"
                {
                    if val.is_string() {
                        *val = Value::String("[REDACTED]".into());
                    }
                } else if k == "content" && val.is_string() {
                    *val = Value::String("[REDACTED]".into());
                } else {
                    redact_json_value(val);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                redact_json_value(item);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_redact_preserves_usage_and_redacts_text() {
        let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":843,\"cache_read_input_tokens\":12400,\"output_tokens\":0}}}\n\nevent: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"secret source code\"}}\n\n";
        let redacted = redact_sse(sse);
        assert!(redacted.contains("843"));
        assert!(redacted.contains("12400"));
        assert!(!redacted.contains("secret source code"));
        assert!(redacted.contains("[REDACTED]"));
    }
}
