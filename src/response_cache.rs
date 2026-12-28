use crate::config::ResponseCacheConfig;
use crate::providers::usage::Usage;
use crate::proxy::headers::{get_header_ci, X_EMBER_RESPONSE_CACHE};
use crate::session::store::SqliteStore;
use anyhow::Result;
use axum::http::HeaderMap;
use regex::Regex;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Compiled regex matchers stored inside `EffectiveConfig` (zero compile on hot path).
pub struct ResponseCacheMatcher {
    pub cacheable: Vec<Regex>,
    pub never_cache: Vec<Regex>,
    pub redact: Vec<Regex>,
    pub ttl_ms: i64,
}

impl ResponseCacheMatcher {
    pub fn from_config(cfg: &ResponseCacheConfig) -> Self {
        let compile = |pats: &[String]| -> Vec<Regex> {
            pats.iter()
                .filter_map(|p| {
                    Regex::new(&format!("(?i){p}"))
                        .or_else(|_| Regex::new(p))
                        .ok()
                })
                .collect()
        };
        let ttl_ms = crate::util::parse_duration(&cfg.ttl)
            .map(|d| d.as_millis().min(i64::MAX as u128) as i64)
            .unwrap_or(3_600_000);
        Self {
            cacheable: compile(&cfg.cacheable_patterns),
            never_cache: compile(&cfg.never_cache_patterns),
            redact: compile(&cfg.redact_patterns),
            ttl_ms,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cacheability {
    Bypass,
    Allow,
    Skip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedResponse {
    pub id: i64,
    pub provider: String,
    pub model: String,
    pub response_blob: Vec<u8>,
    pub response_bytes: i64,
    pub streaming_collapsed: bool,
    pub expires_at: i64,
    pub hit_count: i64,
}

/// Normalize whitespace while preserving token content.
fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn canonicalize_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(normalize_whitespace(s)),
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_value).collect()),
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> = map
                .iter()
                .map(|(k, val)| (k, canonicalize_value(val)))
                .collect();
            let mut out = serde_json::Map::new();
            for (k, val) in sorted {
                out.insert(k.clone(), val);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Compute `sha256(model || canonical_messages_json)` where the messages array is sorted
/// and whitespace-normalized while preserving content.
pub fn prompt_hash(model: &str, body: &Value) -> String {
    let raw_messages = body
        .get("messages")
        .or_else(|| body.get("contents"))
        .or_else(|| body.get("input"))
        .cloned()
        .unwrap_or(Value::Array(Vec::new()));

    let canonical = match raw_messages {
        Value::Array(items) => {
            let mut norm_items: Vec<(String, Value)> = items
                .into_iter()
                .map(|item| {
                    let c = canonicalize_value(&item);
                    let key = serde_json::to_string(&c).unwrap_or_default();
                    (key, c)
                })
                .collect();
            norm_items.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Array(norm_items.into_iter().map(|(_, v)| v).collect())
        }
        other => canonicalize_value(&other),
    };

    let mut hasher = Sha256::new();
    hasher.update(model.as_bytes());
    hasher.update(b"||");
    if let Ok(bytes) = serde_json::to_vec(&canonical) {
        hasher.update(&bytes);
    }
    hex::encode(hasher.finalize())
}

/// Extract text of the first user message across Anthropic, OpenAI, Responses, and Gemini formats.
pub fn first_user_message_text(body: &Value) -> Option<String> {
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for msg in messages {
            if msg.get("role").and_then(Value::as_str) == Some("user") {
                return extract_content_text(msg.get("content")?);
            }
        }
    }
    if let Some(contents) = body.get("contents").and_then(Value::as_array) {
        for item in contents {
            let role = item.get("role").and_then(Value::as_str).unwrap_or("user");
            if role == "user" {
                if let Some(parts) = item.get("parts").and_then(Value::as_array) {
                    let texts: Vec<&str> = parts
                        .iter()
                        .filter_map(|p| p.get("text").and_then(Value::as_str))
                        .collect();
                    if !texts.is_empty() {
                        return Some(texts.join(" "));
                    }
                }
            }
        }
    }
    if let Some(input) = body.get("input") {
        if let Some(s) = input.as_str() {
            return Some(s.to_string());
        }
        if let Some(arr) = input.as_array() {
            for item in arr {
                if item.get("role").and_then(Value::as_str) == Some("user") {
                    if let Some(c) = item.get("content") {
                        return extract_content_text(c);
                    }
                }
            }
        }
    }
    None
}

fn extract_content_text(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = v.as_array() {
        let mut out = String::new();
        for block in arr {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(t);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

/// Evaluate cacheability rules (Phase B.2 & B.6 safety).
pub fn evaluate_cacheability(
    cfg: &crate::config::Config,
    matcher: &ResponseCacheMatcher,
    headers: &HeaderMap,
    agent: &str,
    body: &Value,
    raw_body: &[u8],
) -> Cacheability {
    let hdr = get_header_ci(headers, X_EMBER_RESPONSE_CACHE).map(|s| s.trim().to_ascii_lowercase());
    if hdr.as_deref() == Some("bypass") {
        return Cacheability::Bypass;
    }

    // Safety: never cache PII / redact-pattern matched prompts.
    if !matcher.redact.is_empty() {
        if let Ok(text) = std::str::from_utf8(raw_body) {
            if matcher.redact.iter().any(|re| re.is_match(text)) {
                return Cacheability::Skip;
            }
        }
    }

    if hdr.as_deref() == Some("allow") {
        return Cacheability::Allow;
    }

    let agent_opt_in = cfg.agents.get(agent).is_some_and(|a| a.response_cache);
    let first_user = first_user_message_text(body)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    // `never_cache_patterns` override `cacheable_patterns` and agent opt-in.
    if !first_user.is_empty()
        && matcher
            .never_cache
            .iter()
            .any(|re| re.is_match(&first_user))
    {
        return Cacheability::Skip;
    }

    if agent_opt_in {
        return Cacheability::Allow;
    }

    if cfg.response_cache.enabled
        && !first_user.is_empty()
        && matcher.cacheable.iter().any(|re| re.is_match(&first_user))
    {
        return Cacheability::Allow;
    }

    Cacheability::Skip
}

type CacheLookupRow = (i64, String, String, Vec<u8>, i64, i64, i64, i64);

/// Look up a cached response for `(project_hash, prompt_hash)`.
/// Deletes expired entries immediately and bumps hit metadata on valid hits.
pub fn lookup(
    store: &SqliteStore,
    project_hash: &str,
    prompt_hash: &str,
    now_ms: i64,
) -> Result<Option<CachedResponse>> {
    let conn = store.pool().get()?;
    let row: Option<CacheLookupRow> = conn
        .query_row(
            "SELECT id, provider, model, response_blob, response_bytes,
                    streaming_collapsed, expires_at, hit_count
             FROM response_cache
             WHERE project_hash = ?1 AND prompt_hash = ?2",
            params![project_hash, prompt_hash],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional()?;

    let Some((
        id,
        provider,
        model,
        response_blob,
        response_bytes,
        collapsed,
        expires_at,
        hit_count,
    )) = row
    else {
        return Ok(None);
    };

    if expires_at <= now_ms {
        conn.execute("DELETE FROM response_cache WHERE id = ?1", params![id])?;
        return Ok(None);
    }

    conn.execute(
        "UPDATE response_cache SET hit_count = hit_count + 1, last_hit_at = ?2 WHERE id = ?1",
        params![id, now_ms],
    )?;

    Ok(Some(CachedResponse {
        id,
        provider,
        model,
        response_blob,
        response_bytes,
        streaming_collapsed: collapsed != 0,
        expires_at,
        hit_count: hit_count + 1,
    }))
}

pub fn lookup_by_id(
    store: &SqliteStore,
    project_hash: &str,
    id: i64,
    now_ms: i64,
) -> Result<Option<CachedResponse>> {
    let conn = store.pool().get()?;
    let row: Option<CacheLookupRow> = conn
        .query_row(
            "SELECT id, provider, model, response_blob, response_bytes,
                    streaming_collapsed, expires_at, hit_count
             FROM response_cache
             WHERE project_hash = ?1 AND id = ?2",
            params![project_hash, id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                ))
            },
        )
        .optional()?;

    let Some((
        id,
        provider,
        model,
        response_blob,
        response_bytes,
        collapsed,
        expires_at,
        hit_count,
    )) = row
    else {
        return Ok(None);
    };

    if expires_at <= now_ms {
        conn.execute("DELETE FROM response_cache WHERE id = ?1", params![id])?;
        return Ok(None);
    }

    conn.execute(
        "UPDATE response_cache SET hit_count = hit_count + 1, last_hit_at = ?2 WHERE id = ?1",
        params![id, now_ms],
    )?;

    Ok(Some(CachedResponse {
        id,
        provider,
        model,
        response_blob,
        response_bytes,
        streaming_collapsed: collapsed != 0,
        expires_at,
        hit_count: hit_count + 1,
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn put(
    store: &SqliteStore,
    project_hash: &str,
    prompt_hash: &str,
    provider: &str,
    model: &str,
    response_blob: &[u8],
    streaming_collapsed: bool,
    now_ms: i64,
    ttl_ms: i64,
    max_entries: usize,
    max_size_bytes: u64,
) -> Result<()> {
    let response_bytes = response_blob.len() as u64;
    if max_size_bytes > 0 && response_bytes > max_size_bytes {
        return Ok(());
    }
    let expires_at = now_ms.saturating_add(ttl_ms);
    let mut conn = store.pool().get()?;
    let tx = conn.transaction()?;

    tx.execute(
        "INSERT INTO response_cache (
            project_hash, prompt_hash, provider, model, response_blob,
            response_bytes, streaming_collapsed, created_at, expires_at, last_hit_at, hit_count
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, 0)
         ON CONFLICT(project_hash, prompt_hash) DO UPDATE SET
            provider = excluded.provider,
            model = excluded.model,
            response_blob = excluded.response_blob,
            response_bytes = excluded.response_bytes,
            streaming_collapsed = excluded.streaming_collapsed,
            created_at = excluded.created_at,
            expires_at = excluded.expires_at,
            last_hit_at = NULL,
            hit_count = 0",
        params![
            project_hash,
            prompt_hash,
            provider,
            model,
            response_blob,
            response_bytes as i64,
            i64::from(streaming_collapsed),
            now_ms,
            expires_at,
        ],
    )?;

    // Enforce per-project LRU eviction by entry count and total byte size.
    if max_entries > 0 {
        loop {
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM response_cache WHERE project_hash = ?1",
                params![project_hash],
                |r| r.get(0),
            )?;
            if count <= max_entries as i64 {
                break;
            }
            let evicted = tx.execute(
                "DELETE FROM response_cache WHERE id = (
                    SELECT id FROM response_cache
                    WHERE project_hash = ?1
                    ORDER BY COALESCE(last_hit_at, created_at) ASC, id ASC
                    LIMIT 1
                 )",
                params![project_hash],
            )?;
            if evicted == 0 {
                break;
            }
        }
    }

    if max_size_bytes > 0 {
        loop {
            let total: i64 = tx.query_row(
                "SELECT COALESCE(SUM(response_bytes), 0) FROM response_cache WHERE project_hash = ?1",
                params![project_hash],
                |r| r.get(0),
            )?;
            if total as u64 <= max_size_bytes {
                break;
            }
            let evicted = tx.execute(
                "DELETE FROM response_cache WHERE id = (
                    SELECT id FROM response_cache
                    WHERE project_hash = ?1
                    ORDER BY COALESCE(last_hit_at, created_at) ASC, id ASC
                    LIMIT 1
                 )",
                params![project_hash],
            )?;
            if evicted == 0 {
                break;
            }
        }
    }

    tx.commit()?;
    Ok(())
}

pub fn sweep_expired(store: &SqliteStore, now_ms: i64) -> Result<usize> {
    let conn = store.pool().get()?;
    let deleted = conn.execute(
        "DELETE FROM response_cache WHERE expires_at <= ?1",
        params![now_ms],
    )?;
    Ok(deleted)
}

/// Build a collapsed non-streaming JSON response from assembled streaming SSE text + usage.
pub fn build_collapsed_response(provider: &str, model: &str, text: &str, usage: Usage) -> Vec<u8> {
    let payload = match provider {
        "anthropic" => json!({
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [{"type": "text", "text": text}],
            "usage": {
                "input_tokens": usage.input_tokens,
                "cache_read_input_tokens": usage.cache_read_tokens,
                "cache_creation_input_tokens": usage.cache_create_tokens,
                "output_tokens": usage.output_tokens,
            }
        }),
        "gemini" => json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{"text": text}]
                }
            }],
            "usageMetadata": {
                "promptTokenCount": usage.input_tokens + usage.cache_read_tokens,
                "cachedContentTokenCount": usage.cache_read_tokens,
                "candidatesTokenCount": usage.output_tokens,
            }
        }),
        _ => json!({
            "object": "chat.completion",
            "model": model,
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "content": text},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": usage.input_tokens + usage.cache_read_tokens,
                "prompt_tokens_details": {"cached_tokens": usage.cache_read_tokens},
                "completion_tokens": usage.output_tokens,
                "total_tokens": usage.input_tokens + usage.cache_read_tokens + usage.output_tokens,
            }
        }),
    };
    serde_json::to_vec(&payload).unwrap_or_default()
}
