use crate::config::{CompactionConfig, Config};
use crate::cost;
use crate::providers::usage;
use crate::session::derive::extract_text_content;
use crate::util::{estimate_tokens, infer_provider, strip_provider_prefix};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::time::Duration;

const PROMPT_TEMPLATE: &str = include_str!("prompt.txt");

#[derive(Debug, Clone)]
pub struct CompactionOutcome {
    pub new_body: Option<Vec<u8>>,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub cost_usd: f64,
}

pub fn should_compact(cfg: &CompactionConfig, turn_count: u32, est_tokens: u64) -> bool {
    cfg.enabled && turn_count >= 3 && est_tokens >= cfg.trigger_tokens
}

/// Estimate total token count of a JSON request body's messages/contents.
pub fn estimate_request_tokens(body: &Value) -> u64 {
    [
        "system",
        "systemInstruction",
        "system_instruction",
        "instructions",
        "messages",
        "contents",
        "input",
    ]
    .into_iter()
    .filter_map(|name| body.get(name))
    .map(|value| estimate_tokens(&value.to_string()))
    .sum()
}

/// Split `messages` into `(older, recent)` keeping at least `preserve_tokens` at the tail.
pub fn split_messages(messages: &[Value], preserve_tokens: u64) -> (Vec<Value>, Vec<Value>) {
    if messages.len() <= 1 {
        return (Vec::new(), messages.to_vec());
    }
    let mut kept_tokens = 0u64;
    for (index, message) in messages.iter().enumerate().rev() {
        kept_tokens += estimate_tokens(&message.to_string());
        if kept_tokens >= preserve_tokens && index > 0 && starts_user_turn(message) {
            return (messages[..index].to_vec(), messages[index..].to_vec());
        }
    }
    (Vec::new(), messages.to_vec())
}

fn starts_user_turn(message: &Value) -> bool {
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return false;
    }
    ["content", "parts"].into_iter().all(|field| {
        !message
            .get(field)
            .and_then(Value::as_array)
            .is_some_and(|parts| {
                parts.iter().any(|part| {
                    part.get("type").and_then(Value::as_str) == Some("tool_result")
                        || part.get("functionResponse").is_some()
                        || part.get("function_response").is_some()
                })
            })
    })
}

pub fn build_prompt(target_tokens: u64, older_messages: &[Value]) -> String {
    let mut serialized = String::new();
    for m in older_messages {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("unknown");
        let text = extract_text_content(m.get("content").or_else(|| m.get("parts")))
            .unwrap_or_else(|| m.to_string());
        serialized.push_str(&format!("[{role}]\n{text}\n\n"));
    }
    PROMPT_TEMPLATE
        .replace("{target_tokens}", &target_tokens.to_string())
        .replace("{older_messages}", &serialized)
}

struct SummaryTarget<'a> {
    protocol: &'a str,
    base_url: &'a str,
    headers: HeaderMap,
}

fn summary_target<'a>(
    global: &'a Config,
    model: &'a str,
    upstream: (&str, &str),
    headers: &HeaderMap,
) -> Option<SummaryTarget<'a>> {
    let name = infer_provider(model);
    let endpoint = global.providers.get(name)?;
    let protocol = endpoint.adapter_kind(name);
    let base_url = endpoint.base_url.trim_end_matches('/');
    let same_upstream = name == upstream.0 && base_url == upstream.1.trim_end_matches('/');
    let mut credentials = HeaderMap::new();
    if same_upstream {
        for key in [
            "authorization",
            "x-api-key",
            "x-goog-api-key",
            "anthropic-version",
            "anthropic-beta",
            "openai-organization",
            "openai-project",
        ] {
            if let Some(value) = headers.get(key) {
                credentials.insert(key, value.clone());
            }
        }
    } else if name == infer_provider(&global.compaction.summary_model) {
        let env = global.compaction.summary_api_key_env.as_deref()?;
        let secret = std::env::var(env)
            .ok()
            .filter(|secret| !secret.trim().is_empty())?;
        let (header, value) = match protocol {
            "anthropic" => ("x-api-key", secret),
            "gemini" => ("x-goog-api-key", secret),
            "openai" => (AUTHORIZATION.as_str(), format!("Bearer {secret}")),
            _ => return None,
        };
        credentials.insert(header, HeaderValue::from_str(&value).ok()?);
    } else {
        return None;
    }
    if protocol == "anthropic" && !credentials.contains_key("anthropic-version") {
        credentials.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    Some(SummaryTarget {
        protocol,
        base_url,
        headers: credentials,
    })
}

/// Summarize at an approved upstream, while preserving whole recent user turns.
pub(crate) async fn compact_request(
    client: &reqwest::Client,
    cfg: &Config,
    global: &Config,
    body: &Value,
    upstream: (&str, &str, &str),
    headers: &HeaderMap,
) -> Option<CompactionOutcome> {
    let (field, messages) = ["messages", "contents", "input"]
        .into_iter()
        .find_map(|field| {
            body.get(field)
                .and_then(Value::as_array)
                .map(|messages| (field, messages))
        })?;
    let tokens_before = estimate_request_tokens(body);
    let (older, recent) = split_messages(messages, cfg.compaction.preserve_tokens);
    if older.is_empty() {
        return None;
    }

    let summary_model = &cfg.compaction.summary_model;
    let target = summary_target(global, summary_model, (upstream.0, upstream.1), headers)?;
    let model = strip_provider_prefix(summary_model);
    let limit = cfg.compaction.target_tokens.min(8192);
    let prompt = build_prompt(cfg.compaction.target_tokens, &older);
    let base = target.base_url;
    let (url, payload) = match target.protocol {
        "anthropic" => (
            format!("{base}/v1/messages"),
            json!({
                "model": model, "max_tokens": limit,
                "messages": [{"role": "user", "content": prompt}],
            }),
        ),
        "gemini" => {
            let mut url = reqwest::Url::parse(base).ok()?;
            url.path_segments_mut().ok()?.extend([
                "v1beta",
                "models",
                &format!("{model}:generateContent"),
            ]);
            (
                url.to_string(),
                json!({
                    "generationConfig": {"maxOutputTokens": limit},
                    "contents": [{"role": "user", "parts": [{"text": prompt}]}],
                }),
            )
        }
        "openai" => (
            if base.ends_with("/v1") {
                format!("{base}/chat/completions")
            } else {
                format!("{base}/v1/chat/completions")
            },
            json!({
                "model": model, "max_completion_tokens": limit,
                "messages": [{"role": "user", "content": prompt}],
            }),
        ),
        _ => return None,
    };
    let response = client
        .post(url)
        .headers(target.headers)
        .json(&payload)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let response: Value = response.json().await.ok()?;
    let usage = match target.protocol {
        "anthropic" => usage::parse_anthropic(&response),
        "gemini" => usage::parse_gemini(&response),
        _ => usage::parse_openai(&response),
    };
    let cost_usd = usage
        .zip(cost::lookup_pricing(&cfg.pricing, summary_model))
        .map(|(usage, pricing)| cost::compute(usage, &pricing).total_usd)
        .unwrap_or_default();

    let revised = extract_summary_text(target.protocol, &response)
        .filter(|summary| !summary.trim().is_empty())
        .and_then(|summary| {
            let summary =
                with_preserved_references(summary, &older, &cfg.compaction.preserve_patterns);
            append_summary(body, field, recent, upstream.2, &summary)
        });
    let tokens_after = revised
        .as_ref()
        .map_or(tokens_before, estimate_request_tokens);
    let new_body = revised
        .filter(|_| tokens_after < tokens_before)
        .and_then(|value| serde_json::to_vec(&value).ok());
    Some(CompactionOutcome {
        tokens_after: if new_body.is_some() {
            tokens_after
        } else {
            tokens_before
        },
        new_body,
        tokens_before,
        cost_usd,
    })
}

fn with_preserved_references(mut summary: String, older: &[Value], patterns: &[String]) -> String {
    let transcript = older.iter().map(Value::to_string).collect::<Vec<_>>().join(
        "
",
    );
    let mut references = BTreeSet::new();
    for regex in patterns
        .iter()
        .filter_map(|pattern| regex::Regex::new(pattern).ok())
    {
        for reference in regex
            .find_iter(&transcript)
            .map(|matched| matched.as_str())
            .filter(|text| text.len() <= 200)
            .take(64)
        {
            references.insert(reference);
        }
    }
    for reference in references.into_iter().take(64) {
        summary.push_str(
            "
- ",
        );
        summary.push_str(reference);
    }
    format!("<session-summary>{summary}</session-summary>")
}

fn append_summary(
    body: &Value,
    field: &str,
    mut recent: Vec<Value>,
    provider: &str,
    summary: &str,
) -> Option<Value> {
    let mut body = body.clone();
    match field {
        "contents" => {
            let key = if body.get("system_instruction").is_some() {
                "system_instruction"
            } else {
                "systemInstruction"
            };
            let system = body
                .as_object_mut()?
                .entry(key)
                .or_insert_with(|| json!({"parts": []}));
            system
                .get_mut("parts")?
                .as_array_mut()?
                .push(json!({"text": summary}));
        }
        "input" => {
            let instructions = body
                .get("instructions")
                .and_then(Value::as_str)
                .unwrap_or_default();
            body["instructions"] = json!(format!(
                "{instructions}

{summary}"
            ));
        }
        _ if provider == "anthropic" => {
            if let Some(blocks) = body.get_mut("system").and_then(Value::as_array_mut) {
                blocks.push(json!({"type": "text", "text": summary}));
            } else {
                let instructions = body
                    .get("system")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                body["system"] = json!(format!(
                    "{instructions}

{summary}"
                ));
            }
        }
        _ => {
            let prefix_len = body
                .get(field)?
                .as_array()?
                .iter()
                .take_while(|message| {
                    matches!(
                        message.get("role").and_then(Value::as_str),
                        Some("system" | "developer")
                    )
                })
                .count();
            let mut messages = body.get(field)?.as_array()?[..prefix_len].to_vec();
            messages.push(json!({"role": "system", "content": summary}));
            messages.append(&mut recent);
            recent = messages;
        }
    }
    body[field] = Value::Array(recent);
    Some(body)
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
    fn keeps_anthropic_tool_results_with_their_requests() {
        let messages = json!([
            {"role": "user", "content": "an earlier question"},
            {"role": "user", "content": "Use the tool"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t", "name": "look_up", "input": {}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": "result"}]},
        ]);
        let (_, recent) = split_messages(messages.as_array().unwrap(), 1);
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0]["content"], "Use the tool");
    }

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
