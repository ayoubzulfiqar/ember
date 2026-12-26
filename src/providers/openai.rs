use crate::providers::usage::{self, Usage};
use crate::providers::Provider;

pub struct OpenAiProvider {
    base_url: String,
}

impl OpenAiProvider {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
        }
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
        usage::parse_openai(json)
    }

    fn is_stream_end(&self, _event_name: &str, data: &str) -> bool {
        data.trim() == "[DONE]"
    }

    fn usage_event_names(&self) -> &'static [&'static str] {
        &["message", ""]
    }
}
