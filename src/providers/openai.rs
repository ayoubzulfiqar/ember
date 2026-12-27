use crate::providers::usage::{self, Usage};
use crate::providers::Provider;

/// OpenAI / OpenAI-compatible provider adapter.
///
/// Providers that commonly omit `prompt_tokens_details.cached_tokens`:
/// - Groq (`api.groq.com`)
/// - Ollama (local/older builds)
/// - vLLM without `--enable-prefix-caching`
///
/// When omitted, `parse_openai()` defaults `cache_read_tokens` to 0 and ember
/// logs at DEBUG so users understand why all input is billed as fresh.
pub struct OpenAiProvider {
    base_url: String,
    no_cache_hint: Option<&'static str>,
    responses: bool,
}

impl OpenAiProvider {
    pub fn new(base_url: String) -> Self {
        let trimmed = base_url.trim_end_matches('/').to_string();
        let no_cache_hint = detect_no_cache_provider(&trimmed);
        Self {
            base_url: trimmed,
            no_cache_hint,
            responses: false,
        }
    }

    pub(crate) fn for_responses(mut self) -> Self {
        self.responses = true;
        self
    }

    pub fn no_cache_hint(&self) -> Option<&'static str> {
        self.no_cache_hint
    }
}

/// Detect OpenAI-compatible endpoints known to omit `prompt_tokens_details`.
pub fn detect_no_cache_provider(base_url: &str) -> Option<&'static str> {
    let lower = base_url.to_ascii_lowercase();
    if lower.contains("groq.com") {
        Some("groq")
    } else if lower.contains(":11434") || lower.contains("ollama") {
        Some("ollama")
    } else if lower.contains("vllm") {
        Some("vllm")
    } else {
        None
    }
}

impl Provider for OpenAiProvider {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn endpoint_for(&self, path: &str) -> String {
        if self.base_url.ends_with("/v1") && path.starts_with("/v1/") {
            format!("{}{}", self.base_url, &path[3..])
        } else {
            format!("{}{}", self.base_url, path)
        }
    }

    fn parse_usage(&self, json: &serde_json::Value) -> Option<Usage> {
        if self.responses {
            return usage::parse_openai_responses(json);
        }
        let has_details = json
            .get("usage")
            .and_then(|u| u.get("prompt_tokens_details"))
            .is_some();
        if !has_details {
            if let Some(hint) = self.no_cache_hint {
                tracing::debug!(
                    provider_type = hint,
                    "response omits prompt_tokens_details; treating all input tokens as fresh"
                );
            } else {
                tracing::debug!(
                    base_url = %self.base_url,
                    "OpenAI response omits prompt_tokens_details; defaulting cached_tokens to 0"
                );
            }
        }
        usage::parse_openai(json)
    }

    fn is_stream_end(&self, _event_name: &str, data: &str) -> bool {
        data.trim() == "[DONE]"
    }

    fn usage_event_names(&self) -> &'static [&'static str] {
        &["message", ""]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost::{compute, ModelPricing};

    #[test]
    fn test_groq_and_vllm_no_details() {
        let groq = OpenAiProvider::new("https://api.groq.com/openai/v1".into());
        assert_eq!(groq.no_cache_hint(), Some("groq"));
        let v: serde_json::Value = serde_json::from_str(
            r#"{"usage":{"prompt_tokens":12000,"completion_tokens":300,"total_tokens":12300}}"#,
        )
        .unwrap();
        let u = groq.parse_usage(&v).unwrap();
        assert_eq!(u.input_tokens, 12_000);
        assert_eq!(u.cache_read_tokens, 0);
        let p = ModelPricing {
            input: 0.59,
            cache_read: 0.59,
            cache_create: 0.59,
            output: 0.79,
            provider_type: Some("groq".into()),
        };
        let c = compute(u, &p);
        assert!((c.cold_miss_usd - 0.0).abs() < 1e-9);

        let vllm = OpenAiProvider::new("http://vllm.local:8000/v1".into());
        assert_eq!(vllm.no_cache_hint(), Some("vllm"));
        let u2 = vllm.parse_usage(&v).unwrap();
        assert_eq!(u2.input_tokens, 12_000);
    }
}
