use crate::providers::usage::{self, Usage};
use crate::providers::Provider;

pub struct GeminiProvider {
    base_url: String,
}

impl GeminiProvider {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
        }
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
