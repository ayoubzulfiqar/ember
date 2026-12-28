use crate::session::store::SqliteStore;
use anyhow::Result;
use dashmap::DashMap;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WarmthEntry {
    pub prefix_id: String,
    pub project_hash: String,
    pub provider: String,
    pub model: String,
    pub tokens: u64,
    pub warm_until_ms: i64,
    pub last_warmed_ms: i64,
    pub source: String, // "request" | "keepalive" | "prewarm" | "explicit_create"
}

/// Lock-free in-memory index of prefix warmth keyed by `(project_hash, prefix_id, provider, model)`.
/// Notice: **not** keyed by agent — cross-agent cache sharing is automatic inside a project!
#[derive(Clone, Default)]
pub struct PrefixWarmthTracker {
    entries: Arc<DashMap<(String, String, String, String), WarmthEntry>>,
}

impl PrefixWarmthTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Preload active (unexpired) prefix warmth entries from SQLite on startup.
    pub fn preload(&self, store: &SqliteStore, now_ms: i64) -> Result<usize> {
        let conn = store.pool().get()?;
        let mut stmt = conn.prepare(
            "SELECT w.prefix_id, p.project_hash, w.provider, w.model, p.tokens,
                    w.warm_until, w.last_warmed_at, w.source
             FROM prefix_warmth w
             JOIN prefixes p ON p.id = w.prefix_id
             WHERE w.warm_until > ?1",
        )?;
        let rows = stmt
            .query_map(params![now_ms], |r| {
                Ok(WarmthEntry {
                    prefix_id: r.get(0)?,
                    project_hash: r.get(1)?,
                    provider: r.get(2)?,
                    model: r.get(3)?,
                    tokens: r.get::<_, i64>(4)?.max(0) as u64,
                    warm_until_ms: r.get(5)?,
                    last_warmed_ms: r.get(6)?,
                    source: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let count = rows.len();
        for entry in rows {
            let key = (
                entry.project_hash.clone(),
                entry.prefix_id.clone(),
                entry.provider.clone(),
                entry.model.clone(),
            );
            self.entries.insert(key, entry);
        }
        Ok(count)
    }

    /// Lock-free check: is `(project_hash, prefix_id, provider, model)` currently warm?
    pub fn is_warm(
        &self,
        project_hash: &str,
        prefix_id: &str,
        provider: &str,
        model: &str,
        now_ms: i64,
    ) -> bool {
        let key = (
            project_hash.to_string(),
            prefix_id.to_string(),
            provider.to_string(),
            model.to_string(),
        );
        self.entries
            .get(&key)
            .is_some_and(|e| e.value().warm_until_ms > now_ms)
    }

    /// Return all models in `project_hash` on `provider` where `prefix_id` is currently warm.
    pub fn warm_models_for(
        &self,
        project_hash: &str,
        prefix_id: &str,
        provider: &str,
        now_ms: i64,
    ) -> Vec<String> {
        self.entries
            .iter()
            .filter(|e| {
                let v = e.value();
                v.project_hash == project_hash
                    && v.prefix_id == prefix_id
                    && v.provider == provider
                    && v.warm_until_ms > now_ms
            })
            .map(|e| e.value().model.clone())
            .collect()
    }

    /// Record/refresh warmth in memory immediately (lock-free hot path).
    #[allow(clippy::too_many_arguments)]
    pub fn record_in_memory(
        &self,
        project_hash: &str,
        prefix_id: &str,
        provider: &str,
        model: &str,
        tokens: u64,
        warm_until_ms: i64,
        now_ms: i64,
        source: &str,
    ) -> WarmthEntry {
        let entry = WarmthEntry {
            prefix_id: prefix_id.to_string(),
            project_hash: project_hash.to_string(),
            provider: provider.to_string(),
            model: model.to_string(),
            tokens,
            warm_until_ms,
            last_warmed_ms: now_ms,
            source: source.to_string(),
        };
        self.entries.insert(
            (
                project_hash.to_string(),
                prefix_id.to_string(),
                provider.to_string(),
                model.to_string(),
            ),
            entry.clone(),
        );
        entry
    }

    /// Remove all tracked warmth for a project (used by `ember cache clear --all`).
    pub fn clear_project(&self, project_hash: &str) {
        self.entries.retain(|_, v| v.project_hash != project_hash);
    }

    /// Drop expired entries from memory.
    pub fn sweep_expired(&self, now_ms: i64) {
        self.entries.retain(|_, v| v.warm_until_ms > now_ms);
    }
}

/// Persist a prefix warmth entry to SQLite (`prefixes` + `prefix_warmth`).
/// Stores only the prefix hash and metadata — never prompt content.
pub fn persist_warmth(store: &SqliteStore, entry: &WarmthEntry) -> Result<()> {
    let mut conn = store.pool().get()?;
    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO prefixes (id, project_hash, tokens, created_at, last_used_at, use_count)
         VALUES (?1, ?2, ?3, ?4, ?4, 1)
         ON CONFLICT(id) DO UPDATE SET
           tokens = CASE WHEN excluded.tokens > prefixes.tokens THEN excluded.tokens ELSE prefixes.tokens END,
           last_used_at = MAX(prefixes.last_used_at, excluded.last_used_at),
           use_count = prefixes.use_count + 1",
        params![
            entry.prefix_id,
            entry.project_hash,
            entry.tokens as i64,
            entry.last_warmed_ms
        ],
    )?;
    tx.execute(
        "INSERT INTO prefix_warmth (prefix_id, provider, model, warm_until, last_warmed_at, source)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(prefix_id, provider, model) DO UPDATE SET
           warm_until = MAX(prefix_warmth.warm_until, excluded.warm_until),
           last_warmed_at = excluded.last_warmed_at,
           source = excluded.source",
        params![
            entry.prefix_id,
            entry.provider,
            entry.model,
            entry.warm_until_ms,
            entry.last_warmed_ms,
            entry.source
        ],
    )?;
    tx.commit()?;
    Ok(())
}

/// Fetch details for a single prefix inside a project.
pub fn query_prefix_detail(
    store: &SqliteStore,
    project_hash: &str,
    prefix_id: &str,
) -> Result<Option<Value>> {
    let conn = store.pool().get()?;
    let header: Option<(String, String, i64, i64, i64, i64)> = conn
        .query_row(
            "SELECT id, project_hash, tokens, created_at, last_used_at, use_count
             FROM prefixes WHERE id = ?1 AND project_hash = ?2",
            params![prefix_id, project_hash],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .optional()?;
    let Some((id, proj, tokens, created_at, last_used_at, use_count)) = header else {
        return Ok(None);
    };
    let mut stmt = conn.prepare(
        "SELECT provider, model, warm_until, last_warmed_at, source
         FROM prefix_warmth WHERE prefix_id = ?1 ORDER BY warm_until DESC",
    )?;
    let warmth: Vec<Value> = stmt
        .query_map(params![prefix_id], |r| {
            Ok(serde_json::json!({
                "provider": r.get::<_, String>(0)?,
                "model": r.get::<_, String>(1)?,
                "warm_until": r.get::<_, i64>(2)?,
                "last_warmed_at": r.get::<_, i64>(3)?,
                "source": r.get::<_, String>(4)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(serde_json::json!({
        "prefix_id": id,
        "project_hash": proj,
        "tokens": tokens,
        "created_at": created_at,
        "last_used_at": last_used_at,
        "use_count": use_count,
        "warmth": warmth,
    })))
}

/// Compute a stable prefix hash from the cacheable prefix of a request body.
/// - Anthropic: system + tools + messages up to the last `cache_control` breakpoint (or first message).
/// - Gemini: `systemInstruction` + `tools` + leading `contents` prefix.
/// - OpenAI / Responses: leading system/developer + first user message prefix.
pub fn compute_prefix_hash(body: &Value) -> Option<String> {
    let mut parts: Vec<&Value> = Vec::new();
    for key in ["system", "systemInstruction", "tools"] {
        if let Some(v) = body.get(key) {
            parts.push(v);
        }
    }
    if let Some(msgs) = body.get("messages").and_then(Value::as_array) {
        let mut last_bp: Option<usize> = None;
        for (i, msg) in msgs.iter().enumerate() {
            if has_cache_control_marker(msg) {
                last_bp = Some(i);
            }
        }
        let take_n = match last_bp {
            Some(idx) => idx + 1,
            None => msgs
                .len()
                .saturating_sub(1)
                .max(usize::from(!msgs.is_empty())),
        };
        for m in msgs.iter().take(take_n) {
            parts.push(m);
        }
    } else if let Some(contents) = body.get("contents").and_then(Value::as_array) {
        let take_n = contents
            .len()
            .saturating_sub(1)
            .max(usize::from(!contents.is_empty()));
        for c in contents.iter().take(take_n) {
            parts.push(c);
        }
    } else if let Some(input) = body.get("input") {
        parts.push(input);
    }

    if parts.is_empty() {
        return None;
    }

    let mut hasher = Sha256::new();
    for p in parts {
        if let Ok(bytes) = serde_json::to_vec(p) {
            hasher.update(&bytes);
            hasher.update(b"|");
        }
    }
    Some(hex::encode(hasher.finalize()))
}

fn has_cache_control_marker(value: &Value) -> bool {
    match value {
        Value::Array(arr) => arr.iter().any(has_cache_control_marker),
        Value::Object(map) => {
            map.get("cache_control")
                .is_some_and(|c| c.get("type").and_then(Value::as_str) == Some("ephemeral"))
                || map.get("content").is_some_and(has_cache_control_marker)
        }
        _ => false,
    }
}
