use crate::config::PrewarmConfig;
use crate::prediction::PausePrediction;
use crate::session::store::SqliteStore;
use anyhow::Result;
use rusqlite::params;

/// Check all 6 Phase H.1 trigger conditions for proactive pre-warming.
#[allow(clippy::too_many_arguments)]
pub fn should_prewarm(
    cfg: &PrewarmConfig,
    context_tokens: u64,
    prediction: Option<PausePrediction>,
    ttl_seconds: f64,
    prewarm_count_today: u32,
    prewarm_cost_today: f64,
    provider_supports_prewarm: bool,
) -> bool {
    if !cfg.enabled {
        return false;
    }
    if context_tokens < cfg.min_session_tokens {
        return false;
    }
    let Some(pred) = prediction else {
        return false;
    };
    if pred.predicted_seconds >= ttl_seconds * 0.8 {
        return false;
    }
    if prewarm_count_today >= cfg.max_per_session {
        return false;
    }
    if prewarm_cost_today >= cfg.max_cost_usd {
        return false;
    }
    provider_supports_prewarm
}

/// Record a pre-warming event in SQLite (`prewarm_events`).
pub fn record_prewarm(
    store: &SqliteStore,
    session_id: &str,
    project_hash: &str,
    provider: &str,
    model: &str,
    ts_ms: i64,
    cost_usd: f64,
) -> Result<()> {
    let conn = store.pool().get()?;
    conn.execute(
        "INSERT INTO prewarm_events (session_id, project_hash, provider, model, ts, cost_usd, useful)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        params![session_id, project_hash, provider, model, ts_ms, cost_usd],
    )?;
    Ok(())
}

/// Mark the most recent unresolved prewarm event for a session as useful (1) or wasted (0).
pub fn mark_last_prewarm_outcome(
    store: &SqliteStore,
    session_id: &str,
    useful: bool,
) -> Result<usize> {
    let conn = store.pool().get()?;
    let updated = conn.execute(
        "UPDATE prewarm_events SET useful = ?2
         WHERE id = (
             SELECT id FROM prewarm_events
             WHERE session_id = ?1 AND useful IS NULL
             ORDER BY ts DESC LIMIT 1
         )",
        params![session_id, i64::from(useful)],
    )?;
    Ok(updated)
}

/// Count and sum prewarm cost for a session in the last 24h.
pub fn session_prewarm_usage_today(
    store: &SqliteStore,
    session_id: &str,
    now_ms: i64,
) -> Result<(u32, f64)> {
    let day_ago = now_ms.saturating_sub(24 * 3600 * 1000);
    let conn = store.pool().get()?;
    let (count, cost): (i64, f64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(cost_usd), 0.0)
         FROM prewarm_events
         WHERE session_id = ?1 AND ts >= ?2",
        params![session_id, day_ago],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok((count.max(0) as u32, cost))
}
