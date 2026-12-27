use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_create_tokens: u64,
    pub output_tokens: u64,
}

impl Usage {
    pub fn total_context_tokens(&self) -> u64 {
        self.input_tokens + self.cache_read_tokens + self.cache_create_tokens
    }
}

pub fn parse_anthropic(v: &serde_json::Value) -> Option<Usage> {
    // Handle both top-level `usage` and SSE `message_start` (`message.usage`).
    let u = v
        .get("usage")
        .and_then(serde_json::Value::as_object)
        .or_else(|| v.get("message")?.get("usage")?.as_object())?;
    if ![
        "input_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
        "output_tokens",
    ]
    .iter()
    .any(|key| u.get(*key).is_some_and(serde_json::Value::is_u64))
    {
        return None;
    }
    Some(Usage {
        input_tokens: u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
        cache_read_tokens: u
            .get("cache_read_input_tokens")
            .and_then(|x| x.as_u64())
            .unwrap_or(0),
        cache_create_tokens: u
            .get("cache_creation_input_tokens")
            .and_then(|x| x.as_u64())
            .unwrap_or(0),
        output_tokens: u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
    })
}

pub fn parse_gemini(v: &serde_json::Value) -> Option<Usage> {
    let m = v.get("usageMetadata")?;
    let prompt = m.get("promptTokenCount")?.as_u64()?;
    let cached = m
        .get("cachedContentTokenCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    Some(Usage {
        input_tokens: prompt.saturating_sub(cached),
        cache_read_tokens: cached,
        cache_create_tokens: 0,
        output_tokens: m
            .get("candidatesTokenCount")
            .and_then(|x| x.as_u64())
            .unwrap_or(0),
    })
}

pub fn parse_openai(v: &serde_json::Value) -> Option<Usage> {
    let u = v.get("usage")?;
    let prompt = u.get("prompt_tokens")?.as_u64()?;
    let cached = u
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    Some(Usage {
        input_tokens: prompt.saturating_sub(cached),
        cache_read_tokens: cached,
        cache_create_tokens: 0,
        output_tokens: u
            .get("completion_tokens")
            .and_then(|x| x.as_u64())
            .unwrap_or(0),
    })
}

pub fn parse_openai_responses(v: &serde_json::Value) -> Option<Usage> {
    let response =
        if v.get("type").and_then(serde_json::Value::as_str) == Some("response.completed") {
            v.get("response")?
        } else {
            v
        };
    let usage = response.get("usage")?;
    let input = usage.get("input_tokens")?.as_u64()?;
    let details = usage.get("input_tokens_details");
    let cached = details
        .and_then(|details| details.get("cached_tokens"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
        .min(input);
    Some(Usage {
        input_tokens: input - cached,
        cache_read_tokens: cached,
        cache_create_tokens: 0,
        output_tokens: usage.get("output_tokens")?.as_u64()?,
    })
}

/// Merge partial usage from streaming SSE events into `current`.
pub fn merge(current: &mut Usage, partial: Usage) {
    if partial.input_tokens > 0 {
        current.input_tokens = partial.input_tokens;
    }
    if partial.cache_read_tokens > 0 {
        current.cache_read_tokens = partial.cache_read_tokens;
    }
    if partial.cache_create_tokens > 0 {
        current.cache_create_tokens = partial.cache_create_tokens;
    }
    if partial.output_tokens > 0 {
        current.output_tokens = partial.output_tokens;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_anthropic_fixture() {
        let raw = include_str!("../../tests/fixtures/anthropic_non_stream.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let u = parse_anthropic(&v).unwrap();
        assert_eq!(u.input_tokens, 50_000);
        assert_eq!(u.cache_read_tokens, 10_000);
        assert_eq!(u.cache_create_tokens, 2_000);
        assert_eq!(u.output_tokens, 120);
    }

    #[test]
    fn test_parse_anthropic_message_start() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":1200,"cache_creation_input_tokens":50000,"cache_read_input_tokens":10000,"output_tokens":1}}}"#,
        )
        .unwrap();
        let mut cur = Usage::default();
        merge(&mut cur, parse_anthropic(&v).unwrap());
        let delta: serde_json::Value =
            serde_json::from_str(r#"{"type":"message_delta","usage":{"output_tokens":42}}"#)
                .unwrap();
        merge(&mut cur, parse_anthropic(&delta).unwrap());
        assert_eq!(cur.input_tokens, 1200);
        assert_eq!(cur.cache_create_tokens, 50_000);
        assert_eq!(cur.cache_read_tokens, 10_000);
        assert_eq!(cur.output_tokens, 42);
    }

    #[test]
    fn test_parse_gemini_fixture() {
        let raw = include_str!("../../tests/fixtures/gemini_response.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let u = parse_gemini(&v).unwrap();
        assert_eq!(u.input_tokens, 15_000);
        assert_eq!(u.cache_read_tokens, 45_000);
        assert_eq!(u.cache_create_tokens, 0);
        assert_eq!(u.output_tokens, 250);
    }

    #[test]
    fn test_parse_openai_fixture() {
        let raw = include_str!("../../tests/fixtures/openai_non_stream.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let u = parse_openai(&v).unwrap();
        assert_eq!(u.input_tokens, 10_000);
        assert_eq!(u.cache_read_tokens, 40_000);
        assert_eq!(u.cache_create_tokens, 0);
        assert_eq!(u.output_tokens, 100);
    }

    #[test]
    fn test_anthropic_split_start_and_delta_exact() {
        let mut cur = Usage::default();
        let start: serde_json::Value = serde_json::from_str(
            r#"{"type":"message_start","message":{"usage":{"input_tokens":843,"cache_read_input_tokens":12400,"cache_creation_input_tokens":0,"output_tokens":0}}}"#,
        )
        .unwrap();
        let delta: serde_json::Value =
            serde_json::from_str(r#"{"type":"message_delta","usage":{"output_tokens":127}}"#)
                .unwrap();
        merge(&mut cur, parse_anthropic(&start).unwrap());
        merge(&mut cur, parse_anthropic(&delta).unwrap());
        assert_eq!(
            cur,
            Usage {
                input_tokens: 843,
                cache_read_tokens: 12_400,
                cache_create_tokens: 0,
                output_tokens: 127,
            }
        );
    }

    #[test]
    fn test_gemini_prompt_token_count_includes_cached() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"usageMetadata":{"promptTokenCount":50000,"cachedContentTokenCount":40000,"candidatesTokenCount":300}}"#,
        )
        .unwrap();
        let u = parse_gemini(&v).unwrap();
        assert_eq!(u.input_tokens, 10_000);
        assert_eq!(u.cache_read_tokens, 40_000);
        assert_eq!(u.output_tokens, 300);
    }
}
