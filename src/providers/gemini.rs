use crate::providers::usage::{self, Usage};
use crate::providers::Provider;

/// Gemini provider adapter.
///
/// Quirk: Gemini's `usageMetadata.promptTokenCount` **includes**
/// `cachedContentTokenCount` (unlike Anthropic where `input_tokens` is fresh-only).
/// `usage::parse_gemini()` subtracts cached tokens via `saturating_sub(cached)`.
/// `api_version` is pinned per adapter instance so future API version changes
/// can adjust caching semantics cleanly.
pub struct GeminiProvider {
    base_url: String,
    api_version: String,
}

impl GeminiProvider {
    pub fn new(base_url: String) -> Self {
        Self::with_version(base_url, "v1beta".to_string())
    }

    pub fn with_version(base_url: String, api_version: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_version,
        }
    }

    pub fn api_version(&self) -> &str {
        &self.api_version
    }

    /// Build the Gemini generateContent or streamGenerateContent URL.
    pub fn generate_url(&self, version: &str, model: &str, stream: bool) -> String {
        let bare = model.strip_prefix("gemini/").unwrap_or(model);
        if stream {
            format!(
                "{}/{version}/models/{bare}:streamGenerateContent?alt=sse",
                self.base_url
            )
        } else {
            format!("{}/{version}/models/{bare}:generateContent", self.base_url)
        }
    }
}

impl Provider for GeminiProvider {
    fn name(&self) -> &'static str {
        "gemini"
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn endpoint_for(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn parse_usage(&self, json: &serde_json::Value) -> Option<Usage> {
        usage::parse_gemini(json)
    }

    fn is_stream_end(&self, _event_name: &str, data: &str) -> bool {
        data.trim() == "[DONE]"
    }

    fn usage_event_names(&self) -> &'static [&'static str] {
        &["message", ""]
    }
}
