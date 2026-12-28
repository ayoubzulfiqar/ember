use crate::session::store::SqliteStore;
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Anomaly {
    pub id: Option<i64>,
    pub ts: i64,
    pub project_hash: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub kind: String, // "ttl_shift" | "cost_delta" | "latency_spike" | "error_spike" | "missing_traffic"
    pub severity: String, // "HIGH" | "MEDIUM" | "LOW"
    pub metric: String,
    pub expected: f64,
    pub actual: f64,
    pub details: String,
}

#[derive(Debug, Clone, Default)]
pub struct WindowMetrics {
    pub project_hash: String,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub hit_rate: f64,
    pub cost_usd: f64,
    pub avg_latency_ms: f64,
    pub error_rate: f64,
    pub last_turn_ts: Option<i64>,
}

/// Pure statistical anomaly comparison between baseline and recent windows.
pub fn evaluate_windows(
    baseline: &WindowMetrics,
    recent: &WindowMetrics,
    now_ms: i64,
) -> Vec<Anomaly> {
    let mut out = Vec::new();

    // 1. TTL shift: >= 20% hit-rate drop
    if baseline.hit_rate > 0.0 && (baseline.hit_rate - recent.hit_rate) >= 0.20 {
        out.push(Anomaly {
            id: None,
            ts: now_ms,
            project_hash: recent.project_hash.clone(),
            provider: recent.provider.clone(),
            model: recent.model.clone(),
            agent: recent.agent.clone(),
            kind: "ttl_shift".into(),
            severity: "HIGH".into(),
            metric: "cache_hit_rate".into(),
            expected: baseline.hit_rate,
            actual: recent.hit_rate,
            details: format!(
                "Cache hit rate dropped from {:.1}% to {:.1}%",
                baseline.hit_rate * 100.0,
                recent.hit_rate * 100.0
            ),
        });
    }

    // 2. Cost delta: > 5% cost increase
    if baseline.cost_usd > 0.0 && (recent.cost_usd - baseline.cost_usd) / baseline.cost_usd > 0.05 {
        let pct = ((recent.cost_usd - baseline.cost_usd) / baseline.cost_usd) * 100.0;
        out.push(Anomaly {
            id: None,
            ts: now_ms,
            project_hash: recent.project_hash.clone(),
            provider: recent.provider.clone(),
            model: recent.model.clone(),
            agent: recent.agent.clone(),
            kind: "cost_delta".into(),
            severity: "MEDIUM".into(),
            metric: "cost_usd".into(),
            expected: baseline.cost_usd,
            actual: recent.cost_usd,
            details: format!(
                "Spend increased by {pct:.1}% (${:.4} -> ${:.4})",
                baseline.cost_usd, recent.cost_usd
            ),
        });
    }

    // 3. Latency spike: > 50% increase
    if baseline.avg_latency_ms > 0.0
        && (recent.avg_latency_ms - baseline.avg_latency_ms) / baseline.avg_latency_ms > 0.50
    {
        let pct =
            ((recent.avg_latency_ms - baseline.avg_latency_ms) / baseline.avg_latency_ms) * 100.0;
        out.push(Anomaly {
            id: None,
            ts: now_ms,
            project_hash: recent.project_hash.clone(),
            provider: recent.provider.clone(),
            model: recent.model.clone(),
            agent: recent.agent.clone(),
            kind: "latency_spike".into(),
            severity: "MEDIUM".into(),
            metric: "avg_latency_ms".into(),
            expected: baseline.avg_latency_ms,
            actual: recent.avg_latency_ms,
            details: format!(
                "Latency increased by {pct:.1}% ({:.0}ms -> {:.0}ms)",
                baseline.avg_latency_ms, recent.avg_latency_ms
            ),
        });
    }

    // 4. Error spike: >= 3x baseline error rate
    if baseline.error_rate > 0.0 && recent.error_rate >= baseline.error_rate * 3.0 {
        out.push(Anomaly {
            id: None,
            ts: now_ms,
            project_hash: recent.project_hash.clone(),
            provider: recent.provider.clone(),
            model: recent.model.clone(),
            agent: recent.agent.clone(),
            kind: "error_spike".into(),
            severity: "HIGH".into(),
            metric: "error_rate".into(),
            expected: baseline.error_rate,
            actual: recent.error_rate,
            details: format!(
                "Error rate jumped from {:.2}% to {:.2}%",
                baseline.error_rate * 100.0,
                recent.error_rate * 100.0
            ),
        });
    }

    // 5. Missing traffic: 4h idle on an active project
    let four_hours_ms = 4i64 * 3600 * 1000;
    if let Some(last_ts) = recent.last_turn_ts {
        let idle_ms = now_ms.saturating_sub(last_ts);
        if idle_ms >= four_hours_ms {
            out.push(Anomaly {
                id: None,
                ts: now_ms,
                project_hash: recent.project_hash.clone(),
                provider: recent.provider.clone(),
                model: recent.model.clone(),
                agent: recent.agent.clone(),
                kind: "missing_traffic".into(),
                severity: "LOW".into(),
                metric: "idle_hours".into(),
                expected: 4.0,
                actual: idle_ms as f64 / 3_600_000.0,
                details: format!(
                    "No traffic observed for {:.1}h on active project",
                    idle_ms as f64 / 3_600_000.0
                ),
            });
        }
    }

    out
}

/// Run anomaly detection across all projects using 1h recent vs 24h baseline windows.
pub fn detect_and_store(store: &SqliteStore, now_ms: i64) -> Result<Vec<Anomaly>> {
    let recent_start = now_ms.saturating_sub(3600 * 1000);
    let baseline_start = now_ms.saturating_sub(24 * 3600 * 1000);
    let conn = store.pool().get()?;
    let projects: Vec<String> = conn
        .prepare("SELECT hash FROM projects")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut found = Vec::new();
    for hash in projects {
        let baseline = window_stats(&conn, &hash, baseline_start, recent_start)?;
        let recent = window_stats(&conn, &hash, recent_start, now_ms)?;
        for a in evaluate_windows(&baseline, &recent, now_ms) {
            conn.execute(
                "INSERT INTO anomalies (ts, project_hash, provider, model, agent, kind, severity, metric, expected, actual, details)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    a.ts,
                    a.project_hash,
                    a.provider,
                    a.model,
                    a.agent,
                    a.kind,
                    a.severity,
                    a.metric,
                    a.expected,
                    a.actual,
                    a.details
                ],
            )?;
            found.push(a);
        }
    }
    Ok(found)
}

fn window_stats(
    conn: &rusqlite::Connection,
    project_hash: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<WindowMetrics> {
    let (turns, hits, cost_usd, avg_lat, errors, last_ts): (i64, i64, f64, f64, i64, Option<i64>) =
        conn.query_row(
            "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN cache_read_tokens > 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(cost_usd), 0.0),
                COALESCE(AVG(latency_ms), 0.0),
                COALESCE(SUM(CASE WHEN accounting_status = 'missing_usage' THEN 1 ELSE 0 END), 0),
                MAX(ts)
         FROM turns
         WHERE project_hash = ?1 AND ts >= ?2 AND ts < ?3",
            params![project_hash, from_ms, to_ms],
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
        )?;
    let (hit_rate, error_rate) = if turns > 0 {
        (hits as f64 / turns as f64, errors as f64 / turns as f64)
    } else {
        (0.0, 0.0)
    };
    Ok(WindowMetrics {
        project_hash: project_hash.to_string(),
        provider: None,
        model: None,
        agent: None,
        hit_rate,
        cost_usd,
        avg_latency_ms: avg_lat,
        error_rate,
        last_turn_ts: last_ts,
    })
}

pub fn list_anomalies(
    store: &SqliteStore,
    project_filter: Option<&str>,
    limit: i64,
) -> Result<Vec<Anomaly>> {
    let conn = store.pool().get()?;
    let mut stmt = conn.prepare(
        "SELECT id, ts, project_hash, provider, model, agent, kind, severity, metric, expected, actual, details
         FROM anomalies
         WHERE (?1 IS NULL OR project_hash = ?1)
         ORDER BY ts DESC, id DESC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![project_filter, limit], |r| {
            Ok(Anomaly {
                id: Some(r.get(0)?),
                ts: r.get(1)?,
                project_hash: r.get(2)?,
                provider: r.get(3)?,
                model: r.get(4)?,
                agent: r.get(5)?,
                kind: r.get(6)?,
                severity: r.get(7)?,
                metric: r.get(8)?,
                expected: r.get(9)?,
                actual: r.get(10)?,
                details: r.get(11)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn get_anomaly(store: &SqliteStore, id: i64) -> Result<Option<Anomaly>> {
    let conn = store.pool().get()?;
    let row = conn
        .query_row(
            "SELECT id, ts, project_hash, provider, model, agent, kind, severity, metric, expected, actual, details
             FROM anomalies WHERE id = ?1",
            params![id],
            |r| {
                Ok(Anomaly {
                    id: Some(r.get(0)?),
                    ts: r.get(1)?,
                    project_hash: r.get(2)?,
                    provider: r.get(3)?,
                    model: r.get(4)?,
                    agent: r.get(5)?,
                    kind: r.get(6)?,
                    severity: r.get(7)?,
                    metric: r.get(8)?,
                    expected: r.get(9)?,
                    actual: r.get(10)?,
                    details: r.get(11)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub fn clear_anomalies(store: &SqliteStore, project_filter: Option<&str>) -> Result<usize> {
    let conn = store.pool().get()?;
    let deleted = conn.execute(
        "DELETE FROM anomalies WHERE (?1 IS NULL OR project_hash = ?1)",
        params![project_filter],
    )?;
    Ok(deleted)
}
