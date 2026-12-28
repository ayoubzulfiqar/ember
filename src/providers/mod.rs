pub mod anthropic;
pub mod detect;
pub mod extractors;
pub mod gemini;
pub mod manifest;
pub mod openai;
pub mod usage;

use crate::providers::usage::Usage;

pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    fn base_url(&self) -> &str;
    fn endpoint_for(&self, path: &str) -> String;
    fn parse_usage(&self, json: &serde_json::Value) -> Option<Usage>;
    fn is_stream_end(&self, event_name: &str, data: &str) -> bool;
    fn usage_event_names(&self) -> &'static [&'static str];
}
