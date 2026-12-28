use crate::providers::usage::{self, Usage};
use crate::providers::Provider;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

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

    /// URL to create a Gemini explicit `cachedContent` resource.
    pub fn cached_contents_url(&self, version: &str) -> String {
        format!("{}/{version}/cachedContents", self.base_url)
    }

    /// URL to refresh or delete a specific Gemini `cachedContent` resource.
    pub fn cached_content_url(&self, version: &str, name: &str) -> String {
        let trimmed = name.trim_start_matches('/');
        format!("{}/{version}/{trimmed}", self.base_url)
    }
}

/// Active explicit Gemini `cachedContent` metadata tracked per session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeminiExplicitCacheEntry {
    pub name: String,
    pub model: String,
    pub provider: String,
    pub base_url: String,
    pub api_version: String,
    pub prefix_hash: String,
    pub prefix_len: usize,
    pub cached_tokens: u64,
    pub created_at_nanos: u64,
    pub expires_at_nanos: u64,
    pub last_used_nanos: u64,
    pub ttl_seconds: u64,
    pub api_key_header: Option<(String, String)>,
}

/// In-memory registry of active Gemini explicit `cachedContents` entries keyed by `session_id`.
#[derive(Clone, Default)]
pub struct GeminiCacheRegistry {
    entries: Arc<DashMap<String, GeminiExplicitCacheEntry>>,
}

impl GeminiCacheRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, session_id: &str) -> Option<GeminiExplicitCacheEntry> {
        self.entries.get(session_id).map(|e| e.value().clone())
    }

    pub fn get_valid(&self, session_id: &str, now_nanos: u64) -> Option<GeminiExplicitCacheEntry> {
        let entry = self.entries.get(session_id)?.value().clone();
        if entry.expires_at_nanos > now_nanos {
            Some(entry)
        } else {
            None
        }
    }

    pub fn insert(&self, session_id: String, entry: GeminiExplicitCacheEntry) {
        self.entries.insert(session_id, entry);
    }

    pub fn touch(&self, session_id: &str, now_nanos: u64) {
        if let Some(mut entry) = self.entries.get_mut(session_id) {
            entry.last_used_nanos = now_nanos;
        }
    }

    pub fn remove(&self, session_id: &str) -> Option<GeminiExplicitCacheEntry> {
        self.entries.remove(session_id).map(|(_, v)| v)
    }

    /// Pop all entries whose idle time exceeds their explicit TTL (ready for DELETE).
    pub fn drain_expired(&self, now_nanos: u64) -> Vec<(String, GeminiExplicitCacheEntry)> {
        let expired_keys: Vec<String> = self
            .entries
            .iter()
            .filter(|e| {
                let ttl_nanos = e.value().ttl_seconds.saturating_mul(1_000_000_000);
                now_nanos >= e.value().expires_at_nanos
                    || now_nanos.saturating_sub(e.value().last_used_nanos) > ttl_nanos
            })
            .map(|e| e.key().clone())
            .collect();
        let mut out = Vec::with_capacity(expired_keys.len());
        for k in expired_keys {
            if let Some(pair) = self.entries.remove(&k) {
                out.push(pair);
            }
        }
        out
    }

    /// Delete expired `cachedContents` upstream (best effort).
    pub async fn cleanup_expired(&self, client: &reqwest::Client, now_nanos: u64) -> usize {
        let expired = self.drain_expired(now_nanos);
        let count = expired.len();
        for (_session_id, entry) in expired {
            let provider = GeminiProvider::with_version(entry.base_url, entry.api_version);
            let url = provider.cached_content_url(provider.api_version(), &entry.name);
            let mut req = client.delete(&url).timeout(Duration::from_secs(10));
            if let Some((hk, hv)) = entry.api_key_header {
                req = req.header(hk, hv);
            }
            if let Err(error) = req.send().await {
                tracing::debug!(%error, name = %entry.name, "failed to delete expired Gemini cachedContent");
            }
        }
        count
    }

    pub fn active_count(&self) -> usize {
        self.entries.len()
    }
}

/// Build the payload for `POST /{version}/cachedContents`.
/// Splits `contents` into prefix (all items before the last turn when len > 1, or all items)
/// and includes `systemInstruction` if present.
pub fn build_cached_content_payload(
    model: &str,
    body: &Value,
    ttl_seconds: u64,
) -> Option<(Value, usize)> {
    let contents = body.get("contents")?.as_array()?;
    if contents.is_empty() {
        return None;
    }
    let prefix_len = if contents.len() > 1 {
        contents.len() - 1
    } else {
        contents.len()
    };
    let bare = model.strip_prefix("gemini/").unwrap_or(model);
    let model_ref = if bare.starts_with("models/") {
        bare.to_string()
    } else {
        format!("models/{bare}")
    };
    let mut payload = serde_json::Map::new();
    payload.insert("model".into(), Value::String(model_ref));
    payload.insert(
        "contents".into(),
        Value::Array(contents[..prefix_len].to_vec()),
    );
    if let Some(sys) = body.get("systemInstruction") {
        payload.insert("systemInstruction".into(), sys.clone());
    }
    if let Some(tools) = body.get("tools") {
        payload.insert("tools".into(), tools.clone());
    }
    payload.insert("ttl".into(), Value::String(format!("{ttl_seconds}s")));
    Some((Value::Object(payload), prefix_len))
}

/// Rewrite a Gemini generateContent body to reference an existing `cachedContent`
/// and omit the already-cached prefix from `contents`.
pub fn rewrite_with_cached_content(body: &Value, cache_name: &str, prefix_len: usize) -> Value {
    let mut next = body.clone();
    if let Some(obj) = next.as_object_mut() {
        obj.insert(
            "cachedContent".into(),
            Value::String(cache_name.to_string()),
        );
        obj.remove("systemInstruction");
        obj.remove("tools");
        if let Some(Value::Array(contents)) = obj.get_mut("contents") {
            if contents.len() > prefix_len {
                let tail = contents.split_off(prefix_len);
                *contents = tail;
            } else if contents.len() == prefix_len {
                obj.insert("contents".into(), json!([]));
            }
        }
    }
    next
}

/// Estimate Gemini explicit cache storage cost (USD per 1M tokens per hour default $1.00).
pub fn storage_cost_usd(cached_tokens: u64, ttl_seconds: u64, rate_per_1m_per_hour: f64) -> f64 {
    let hours = ttl_seconds as f64 / 3600.0;
    (cached_tokens as f64 / 1_000_000.0) * hours * rate_per_1m_per_hour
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
