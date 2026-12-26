use crate::config::{CompactionConfig, Config};
use crate::cost;
use crate::providers::usage;
use crate::session::derive::extract_text_content;
use crate::util::{estimate_tokens, infer_provider, strip_provider_prefix};
use serde_json::{json, Value};

const PROMPT_TEMPLATE: &str = include_str!("prompt.txt");

#[derive(Debug, Clone)]
pub struct CompactionOutcome {
    pub new_body: Vec<u8>,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub cost_usd: f64,
}

pub fn should_compact(cfg: &CompactionConfig, turn_count: u32, est_tokens: u64) -> bool {
    cfg.enabled && turn_count >= 3 && est_tokens >= cfg.trigger_tokens
}

/// Estimate total token count of a JSON request body's messages/contents.
pub fn estimate_request_tokens(body: &Value) -> u64 {
    let mut total = 0u64;
    if let Some(sys) = body.get("system") {
        if let Some(s) = sys.as_str() {
            total += estimate_tokens(s);
        } else if let Some(t) = extract_text_content(Some(sys)) {
            total += estimate_tokens(&t);
        }
    }
    if let Some(msgs) = body.get("messages").and_then(|v| v.as_array()) {
        for m in msgs {
            if let Some(t) = extract_text_content(m.get("content")) {
                total += estimate_tokens(&t);
            } else {
                total += estimate_tokens(&m.to_string());
            }
        }
    }
    if let Some(contents) = body.get("contents").and_then(|v| v.as_array()) {
        for c in contents {
            if let Some(parts) = c.get("parts").and_then(|v| v.as_array()) {
                for p in parts {
                    if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                        total += estimate_tokens(t);
                    }
                }
            }
        }
    }
    total
}

/// Split `messages` into `(older, recent)` keeping at least `preserve_tokens` at the tail.
pub fn split_messages(messages: &[Value], preserve_tokens: u64) -> (Vec<Value>, Vec<Value>) {
    if messages.len() <= 1 {
        return (Vec::new(), messages.to_vec());
    }
    let mut kept_tokens = 0u64;
    let mut split_idx = messages.len();
    for (idx, msg) in messages.iter().enumerate().rev() {
        let tok = extract_text_content(msg.get("content"))
            .map(|s| estimate_tokens(&s))
            .unwrap_or_else(|| estimate_tokens(&msg.to_string()));
        if split_idx < messages.len() && kept_tokens >= preserve_tokens {
            break;
        }
        kept_tokens += tok;
        split_idx = idx;
    }
    if split_idx == 0 {
        return (Vec::new(), messages.to_vec());
    }
    (
        messages[..split_idx].to_vec(),
        messages[split_idx..].to_vec(),
    )
}

pub fn build_prompt(target_tokens: u64, older_messages: &[Value]) -> String {
    let mut serialized = String::new();
    for m in older_messages {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("unknown");
        let text = extract_text_content(m.get("content")).unwrap_or_else(|| m.to_string());
        serialized.push_str(&format!("[{role}]\n{text}\n\n"));
    }
    PROMPT_TEMPLATE
        .replace("{target_tokens}", &target_tokens.to_string())
        .replace("{older_messages}", &serialized)
}

/// Run compaction synchronously against `cfg.compaction.summary_model`.
/// Fail-open: returns `None` on any error so caller forwards original messages unchanged.
pub async fn compact_request(
    client: &reqwest::Client,
    cfg: &Config,
    body: &Value,
    auth_header: Option<&str>,
    api_key_header: Option<&str>,
) -> Option<CompactionOutcome> {
    let messages = body.get("messages")?.as_array()?;
    let tokens_before = estimate_request_tokens(body);
    let (older, recent) = split_messages(messages, cfg.compaction.preserve_tokens);
    if older.is_empty() {
        return None;
    }

    let prompt = build_prompt(cfg.compaction.target_tokens, &older);
    let summary_model = &cfg.compaction.summary_model;
    let provider = infer_provider(summary_model);
    let bare_model = strip_provider_prefix(summary_model);

    let (url, payload) = match provider {
        "anthropic" => {
            let base = cfg.providers.anthropic.base_url.trim_end_matches('/');
            (
                format!("{base}/v1/messages"),
                json!({
                    "model": bare_model,
                    "max_tokens": cfg.compaction.target_tokens.min(8192),
                    "messages": [{"role": "user", "content": prompt}],
                }),
            )
        }
        "gemini" => {
            let base = cfg.providers.gemini.base_url.trim_end_matches('/');
            (
                format!("{base}/v1beta/models/{bare_model}:generateContent"),
                json!({
                    "contents": [{"role": "user", "parts": [{"text": prompt}]}],
                }),
            )
        }
        _ => {
            let base = cfg.providers.openai.base_url.trim_end_matches('/');
            let url = if base.ends_with("/v1") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            };
            (
                url,
                json!({
                    "model": bare_model,
                    "messages": [{"role": "user", "content": prompt}],
                }),
            )
        }
    };

    let mut req = client.post(&url).json(&payload);
    if let Some(a) = auth_header {
        req = req.header("authorization", a);
    }
    if let Some(k) = api_key_header {
        if provider == "anthropic" {
            req = req.header("x-api-key", k);
        } else if provider == "gemini" {
            req = req.header("x-goog-api-key", k);
        }
    }

    let resp = match req.send().await {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            tracing::warn!(status = %r.status(), "compaction summary call returned non-2xx; failing open");
            return None;
        }
        Err(e) => {
            tracing::warn!(error = %e, "compaction summary call failed; failing open");
            return None;
        }
    };

    let resp_json: Value = match resp.json().await {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!(error = %e, "compaction summary JSON parse failed; failing open");
            return None;
        }
    };

    let summary_text = extract_summary_text(provider, &resp_json)?;
    let parsed_usage = match provider {
        "anthropic" => usage::parse_anthropic(&resp_json),
        "gemini" => usage::parse_gemini(&resp_json),
        _ => usage::parse_openai(&resp_json),
    }
    .unwrap_or_default();

    let cost_usd = cost::lookup_pricing(&cfg.pricing, summary_model)
        .map(|p| cost::compute(parsed_usage, &p).total_usd)
        .unwrap_or(0.0);

    let mut new_messages = Vec::with_capacity(1 + recent.len());
    new_messages.push(json!({
        "role": "system",
        "content": format!("<session-summary>{summary_text}</session-summary>"),
    }));
    new_messages.extend(recent);

    let mut new_body = body.clone();
    if let Some(obj) = new_body.as_object_mut() {
        obj.insert("messages".to_string(), Value::Array(new_messages));
    }
    let tokens_after = estimate_request_tokens(&new_body);
    let new_bytes = serde_json::to_vec(&new_body).ok()?;

    Some(CompactionOutcome {
        new_body: new_bytes,
        tokens_before,
        tokens_after,
        cost_usd,
    })
}

fn extract_summary_text(provider: &str, v: &Value) -> Option<String> {
    match provider {
        "anthropic" => v
            .get("content")
            .and_then(|c| c.as_array())
            .and_then(|arr| {
                arr.iter()
                    .find_map(|b| b.get("text").and_then(|t| t.as_str()))
            })
            .map(String::from),
        "gemini" => v
            .get("candidates")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("content"))
            .and_then(|c| c.get("parts"))
            .and_then(|p| p.as_array())
            .and_then(|arr| arr.first())
            .and_then(|p| p.get("text"))
            .and_then(|t| t.as_str())
            .map(String::from),
        _ => v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|t| t.as_str())
            .map(String::from),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_should_compact() {
        let mut cfg = CompactionConfig::default();
        assert!(!should_compact(&cfg, 10, 100_000));
        cfg.enabled = true;
        assert!(!should_compact(&cfg, 2, 100_000));
        assert!(!should_compact(&cfg, 5, 50_000));
        assert!(should_compact(&cfg, 3, 80_000));
    }

    #[test]
    fn test_split_messages_preserves_tail() {
        let msgs = vec![
            json!({"role": "user", "content": "a".repeat(4000)}),
            json!({"role": "assistant", "content": "b".repeat(4000)}),
            json!({"role": "user", "content": "c".repeat(4000)}),
            json!({"role": "assistant", "content": "d".repeat(4000)}),
        ];
        let (older, recent) = split_messages(&msgs, 1500);
        assert_eq!(older.len(), 2);
        assert_eq!(recent.len(), 2);
    }

    #[test]
    fn test_build_prompt_contains_template_sections() {
        let msgs = vec![json!({"role": "user", "content": "file: src/router.rs Foo::bar"})];
        let p = build_prompt(30_000, &msgs);
        assert!(p.contains("30000"));
        assert!(p.contains("file: src/router.rs Foo::bar"));
        assert!(p.contains("Decisions, Open"));
    }
}
