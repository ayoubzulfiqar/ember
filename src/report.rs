use crate::session::store::{
    ModelAttributionRow, PauseBucketRow, SessionAttributionRow, SessionCostBreakdown, SqliteStore,
};
use crate::ttl::TtlRegistry;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TtlSuggestion {
    pub model: String,
    pub configured_secs: u64,
    pub empirical_secs: u64,
    pub evidence_bucket: String,
    pub evidence_miss_pct: f64,
}

pub fn attribution_pause_bucket(
    store: &SqliteStore,
    project_hash: &str,
    since: Duration,
    now_unix_ms: i64,
) -> Result<Vec<PauseBucketRow>> {
    let cutoff = now_unix_ms.saturating_sub(since.as_millis() as i64);
    store.query_attribution_pause_bucket(project_hash, cutoff)
}

pub fn attribution_by_model(
    store: &SqliteStore,
    project_hash: &str,
    since: Duration,
    now_unix_ms: i64,
) -> Result<Vec<ModelAttributionRow>> {
    let cutoff = now_unix_ms.saturating_sub(since.as_millis() as i64);
    store.query_attribution_by_model(project_hash, cutoff)
}

pub fn attribution_by_session(
    store: &SqliteStore,
    project_hash: &str,
    since: Duration,
    now_unix_ms: i64,
) -> Result<Vec<SessionAttributionRow>> {
    let cutoff = now_unix_ms.saturating_sub(since.as_millis() as i64);
    store.query_attribution_by_session(project_hash, cutoff)
}

pub fn session_cost(store: &SqliteStore, session_id: &str) -> Result<Option<SessionCostBreakdown>> {
    store.query_session_cost(session_id)
}

/// Format pause-bucket attribution rows into the CLI table matching the project spec.
pub fn format_pause_bucket_table(
    project_path: &str,
    project_hash: &str,
    rows: &[PauseBucketRow],
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Project: {project_path} (hash: {project_hash})\n\n"
    ));
    out.push_str(&format!(
        "{:<11} {:<20} {:>6}  {:>6}  {:>8}  {:>9}\n",
        "Bucket", "Model", "Turns", "Miss%", "Total$", "ColdMiss$"
    ));

    let mut total_usd = 0.0;
    let mut total_cold = 0.0;
    for r in rows {
        total_usd += r.total_usd;
        total_cold += r.cold_miss_usd;
        out.push_str(&format!(
            "{:<11} {:<20} {:>6}  {:>5.1}%  {:>8.2}  {:>9.2}\n",
            r.bucket, r.model_used, r.turns, r.miss_pct, r.total_usd, r.cold_miss_usd
        ));
    }

    out.push_str(&format!(
        "{:<11} {:<20} {:>6}  {:>6}  {:>8}  {:>9}\n",
        "", "", "", "", "────────", "─────────"
    ));
    out.push_str(&format!(
        "{:<11} {:<20} {:>6}  {:>6}  {:>8.2}  {:>9.2}\n",
        "", "", "", "", total_usd, total_cold
    ));

    let overhead = if total_usd > 0.0 {
        (total_cold / total_usd) * 100.0
    } else {
        0.0
    };
    out.push_str(&format!(
        "\nCold-miss overhead: {overhead:.1}% of total spend\n"
    ));
    out
}

pub fn format_model_table(
    project_path: &str,
    project_hash: &str,
    rows: &[ModelAttributionRow],
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Project: {project_path} (hash: {project_hash})\n\n"
    ));
    out.push_str(&format!(
        "{:<28} {:>6}  {:>6}  {:>8}  {:>9}\n",
        "Model", "Turns", "Miss%", "Total$", "ColdMiss$"
    ));
    let mut total_usd = 0.0;
    let mut total_cold = 0.0;
    for r in rows {
        total_usd += r.total_usd;
        total_cold += r.cold_miss_usd;
        out.push_str(&format!(
            "{:<28} {:>6}  {:>5.1}%  {:>8.2}  {:>9.2}\n",
            r.model_used, r.turns, r.miss_pct, r.total_usd, r.cold_miss_usd
        ));
    }
    let overhead = if total_usd > 0.0 {
        (total_cold / total_usd) * 100.0
    } else {
        0.0
    };
    out.push_str(&format!(
        "\nTotal: ${total_usd:.2} | ColdMiss: ${total_cold:.2} ({overhead:.1}%)\n"
    ));
    out
}

pub fn format_session_table(
    project_path: &str,
    project_hash: &str,
    rows: &[SessionAttributionRow],
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Project: {project_path} (hash: {project_hash})\n\n"
    ));
    out.push_str(&format!(
        "{:<42} {:<12} {:>6}  {:>8}  {:>9}\n",
        "Session", "Agent", "Turns", "Total$", "ColdMiss$"
    ));
    for r in rows {
        out.push_str(&format!(
            "{:<42} {:<12} {:>6}  {:>8.2}  {:>9.2}\n",
            r.session_id, r.agent, r.turns, r.total_usd, r.cold_miss_usd
        ));
    }
    out
}

/// Suggest empirical TTL updates from the last 7 days of turn history.
/// Finds the largest pause bucket where miss% < 20%.
pub fn suggest_ttls(
    store: &SqliteStore,
    project_hash: &str,
    ttl_registry: &TtlRegistry,
    now_unix_ms: i64,
) -> Result<Vec<TtlSuggestion>> {
    let seven_days_ms = 7i64 * 24 * 3600 * 1000;
    let stats = store.query_ttl_stats(project_hash, now_unix_ms.saturating_sub(seven_days_ms))?;

    let mut by_model: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for s in stats {
        by_model.entry(s.model_used.clone()).or_default().push(s);
    }

    let mut suggestions = Vec::new();
    for (model, buckets) in by_model {
        let mut best_warm_upper = 0u64;
        let mut first_cold: Option<(String, f64)> = None;
        for b in &buckets {
            if b.miss_pct < 20.0 {
                best_warm_upper = best_warm_upper.max(b.upper_bound_secs);
            } else if first_cold.is_none() {
                first_cold = Some((b.bucket_label.clone(), b.miss_pct));
            }
        }
        let configured = ttl_registry.for_model(&model).as_secs();
        if best_warm_upper > 0 && best_warm_upper != configured {
            let (ev_bucket, ev_pct) = first_cold.unwrap_or_else(|| ("-".to_string(), 0.0));
            suggestions.push(TtlSuggestion {
                model,
                configured_secs: configured,
                empirical_secs: best_warm_upper,
                evidence_bucket: ev_bucket,
                evidence_miss_pct: ev_pct,
            });
        }
    }

    Ok(suggestions)
}
