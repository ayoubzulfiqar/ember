use crate::providers::usage::{self, Usage};
use crate::providers::Provider;

pub struct AnthropicProvider {
    base_url: String,
}

impl AnthropicProvider {
    pub fn new(base_url: String) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
        }
    }
}

impl Provider for AnthropicProvider {
    fn name(&self) -> &'static str {
        "anthropic"
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn endpoint_for(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn parse_usage(&self, json: &serde_json::Value) -> Option<Usage> {
        usage::parse_anthropic(json)
    }

    fn is_stream_end(&self, event_name: &str, data: &str) -> bool {
        event_name == "message_stop" || data == "[DONE]"
    }

    fn usage_event_names(&self) -> &'static [&'static str] {
        &["message_start", "message_delta"]
    }
}
