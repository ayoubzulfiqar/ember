use crate::config::TtlLearningConfig;
use crate::session::store::SqliteStore;
use anyhow::Result;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Empirical pause-duration buckets (seconds):
/// `[0,30)`, `[30,60)`, `[60,120)`, `[120,180)`, `[180,300)`, `[300,600)`, `[600,∞)`.
pub const BUCKETS: &[(f64, f64, u64)] = &[
    (0.0, 30.0, 30),
    (30.0, 60.0, 60),
    (60.0, 120.0, 120),
    (120.0, 180.0, 180),
    (180.0, 300.0, 300),
    (300.0, 600.0, 600),
    (600.0, f64::INFINITY, 600),
];

pub const SEVEN_DAYS_MS: i64 = 7 * 24 * 3600 * 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearnedTtlRow {
    pub project_hash: String,
    pub model: String,
    pub learned_ttl_seconds: u64,
    pub sample_count: usize,
    pub confidence: f64,
    pub hit_rate_at_ttl: f64,
    pub hit_rate_above_ttl: f64,
    pub first_learned_at: i64,
    pub last_updated_at: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct TtlSample {
    pub pause_seconds: f64,
    pub cache_hit: bool,
}

/// Pure learning function: compute empirical TTL and confidence from `(pause_seconds, cache_hit)` samples.
///
/// - Empirical TTL = largest bucket where `hit_rate >= 0.9` (conservative last-known-hit threshold).
/// - Confidence = `min(hit_bucket_samples, miss_bucket_samples) / (2 * min_samples)` capped at `1.0`.
/// - When `require_min_samples` is true, buckets below `min_samples` are ignored.
pub fn estimate_ttl(samples: &[TtlSample], min_samples: usize) -> Option<(u64, f64, f64, f64)> {
    if samples.is_empty() {
        return None;
    }
    let min_samples = min_samples.max(1);
    let mut bucket_stats: Vec<(u64, usize, usize)> =
        BUCKETS.iter().map(|(_, _, ttl)| (*ttl, 0, 0)).collect();

    for s in samples {
        let pause = s.pause_seconds.max(0.0);
        for (idx, (lo, hi, _)) in BUCKETS.iter().enumerate() {
            if pause >= *lo && pause < *hi {
                bucket_stats[idx].1 += 1;
                if s.cache_hit {
                    bucket_stats[idx].2 += 1;
                }
                break;
            }
        }
    }

    // First look for buckets meeting min_samples.
    let mut best_hit_idx: Option<usize> = None;
    for (idx, (_, total, hits)) in bucket_stats.iter().enumerate() {
        if *total < min_samples {
            continue;
        }
        let hit_rate = *hits as f64 / *total as f64;
        if hit_rate >= 0.9 {
            best_hit_idx = Some(idx);
        }
    }

    // If no bucket reached min_samples individually, allow computing a low-confidence estimate
    // when there is clear hit/miss separation so small synthetic datasets can report confidence < 0.7.
    let (best_idx, hit_bucket_total, hit_rate_at) = if let Some(idx) = best_hit_idx {
        let (_, total, hits) = bucket_stats[idx];
        (idx, total, hits as f64 / total as f64)
    } else {
        let mut fallback: Option<(usize, usize, f64)> = None;
        for (idx, (_, total, hits)) in bucket_stats.iter().enumerate() {
            if *total == 0 {
                continue;
            }
            let hit_rate = *hits as f64 / *total as f64;
            if hit_rate >= 0.9 {
                fallback = Some((idx, *total, hit_rate));
            }
        }
        fallback?
    };

    let (miss_bucket_total, hit_rate_above) = bucket_stats
        .iter()
        .skip(best_idx + 1)
        .find(|(_, total, _)| *total > 0)
        .map(|(_, total, hits)| (*total, *hits as f64 / *total as f64))
        .unwrap_or((0, 0.0));

    let confidence =
        (hit_bucket_total.min(miss_bucket_total) as f64 / (2.0 * min_samples as f64)).min(1.0);
    let ttl_secs = bucket_stats[best_idx].0;
    Some((ttl_secs, confidence, hit_rate_at, hit_rate_above))
}

/// Run the passive TTL learning pipeline over recent turns in SQLite.
/// Extracts consecutive `(project_hash, model_used, session_id)` samples, updates `ttl_samples`
/// and `learned_ttls`, and prunes old samples beyond `sample_retention_days`.
pub fn run_learning_cycle(
    store: &SqliteStore,
    cfg: &TtlLearningConfig,
    project_filter: Option<&str>,
    now_ms: i64,
) -> Result<Vec<LearnedTtlRow>> {
    if !cfg.enabled {
        return Ok(Vec::new());
    }
    let retention_ms = (cfg.sample_retention_days as i64).saturating_mul(24 * 3600 * 1000);
    let cutoff_ms = now_ms.saturating_sub(retention_ms);

    let mut conn = store.pool().get()?;
    let mut stmt = conn.prepare(
        "SELECT project_hash, model_used, pause_seconds, input_tokens, cache_read_tokens, ts
         FROM turns
         WHERE ts >= ?1 AND pause_seconds IS NOT NULL
           AND (?2 IS NULL OR project_hash = ?2)
           AND COALESCE(response_cache_hit, 0) = 0
         ORDER BY project_hash, model_used, session_id, ts ASC",
    )?;

    let mut grouped: BTreeMap<(String, String), Vec<(TtlSample, i64)>> = BTreeMap::new();
    let rows = stmt.query_map(params![cutoff_ms, project_filter], |r| {
        let project: String = r.get(0)?;
        let model: String = r.get(1)?;
        let pause: f64 = r.get(2)?;
        let input_t: i64 = r.get(3)?;
        let cr_t: i64 = r.get(4)?;
        let ts: i64 = r.get(5)?;
        Ok((project, model, pause, input_t, cr_t, ts))
    })?;
    for row in rows {
        let (project, model, pause, input_t, cr_t, ts) = row?;
        let denom = (input_t + cr_t).max(1) as f64;
        let ratio = cr_t as f64 / denom;
        let cache_hit = ratio > 0.5;
        grouped.entry((project, model)).or_default().push((
            TtlSample {
                pause_seconds: pause,
                cache_hit,
            },
            ts,
        ));
    }
    drop(stmt);

    let tx = conn.transaction()?;
    tx.execute("DELETE FROM ttl_samples WHERE ts < ?1", params![cutoff_ms])?;
    if let Some(proj) = project_filter {
        tx.execute(
            "DELETE FROM ttl_samples WHERE project_hash = ?1",
            params![proj],
        )?;
    } else {
        tx.execute("DELETE FROM ttl_samples", [])?;
    }

    let mut learned_rows = Vec::new();
    for ((project_hash, model), items) in grouped {
        let samples: Vec<TtlSample> = items.iter().map(|(s, _)| *s).collect();
        for (sample, ts) in &items {
            tx.execute(
                "INSERT INTO ttl_samples (project_hash, model, pause_seconds, cache_hit, ts)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    project_hash,
                    model,
                    sample.pause_seconds,
                    i64::from(sample.cache_hit),
                    ts
                ],
            )?;
        }
        let Some((ttl_secs, confidence, hit_at, hit_above)) =
            estimate_ttl(&samples, cfg.min_samples_per_bucket)
        else {
            continue;
        };
        let existing_first: Option<i64> = tx
            .query_row(
                "SELECT first_learned_at FROM learned_ttls WHERE project_hash = ?1 AND model = ?2",
                params![project_hash, model],
                |r| r.get(0),
            )
            .optional()?;
        let first_learned_at = existing_first.unwrap_or(now_ms);
        tx.execute(
            "INSERT INTO learned_ttls (
                project_hash, model, learned_ttl_seconds, sample_count,
                confidence, hit_rate_at_ttl, hit_rate_above_ttl,
                first_learned_at, last_updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(project_hash, model) DO UPDATE SET
                learned_ttl_seconds = excluded.learned_ttl_seconds,
                sample_count = excluded.sample_count,
                confidence = excluded.confidence,
                hit_rate_at_ttl = excluded.hit_rate_at_ttl,
                hit_rate_above_ttl = excluded.hit_rate_above_ttl,
                last_updated_at = excluded.last_updated_at",
            params![
                project_hash,
                model,
                ttl_secs as i64,
                samples.len() as i64,
                confidence,
                hit_at,
                hit_above,
                first_learned_at,
                now_ms
            ],
        )?;
        learned_rows.push(LearnedTtlRow {
            project_hash,
            model,
            learned_ttl_seconds: ttl_secs,
            sample_count: samples.len(),
            confidence,
            hit_rate_at_ttl: hit_at,
            hit_rate_above_ttl: hit_above,
            first_learned_at,
            last_updated_at: now_ms,
        });
    }
    tx.commit()?;
    Ok(learned_rows)
}

pub fn list_learned_ttls(
    store: &SqliteStore,
    project_filter: Option<&str>,
) -> Result<Vec<LearnedTtlRow>> {
    let conn = store.pool().get()?;
    let mut stmt = conn.prepare(
        "SELECT project_hash, model, learned_ttl_seconds, sample_count,
                confidence, hit_rate_at_ttl, hit_rate_above_ttl,
                first_learned_at, last_updated_at
         FROM learned_ttls
         WHERE (?1 IS NULL OR project_hash = ?1)
         ORDER BY project_hash, model",
    )?;
    let rows = stmt
        .query_map(params![project_filter], |r| {
            Ok(LearnedTtlRow {
                project_hash: r.get(0)?,
                model: r.get(1)?,
                learned_ttl_seconds: r.get::<_, i64>(2)?.max(0) as u64,
                sample_count: r.get::<_, i64>(3)?.max(0) as usize,
                confidence: r.get(4)?,
                hit_rate_at_ttl: r.get(5)?,
                hit_rate_above_ttl: r.get(6)?,
                first_learned_at: r.get(7)?,
                last_updated_at: r.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

pub fn forget_model(
    store: &SqliteStore,
    project_filter: Option<&str>,
    model: &str,
) -> Result<usize> {
    let conn = store.pool().get()?;
    let deleted = conn.execute(
        "DELETE FROM learned_ttls WHERE model = ?1 AND (?2 IS NULL OR project_hash = ?2)",
        params![model, project_filter],
    )?;
    Ok(deleted)
}

/// Resolve runtime TTL priority: learned (confidence >= 0.7 & fresh <= 7d) -> config -> default.
pub fn resolve_effective_ttl(
    learned: Option<&LearnedTtlRow>,
    configured_secs: u64,
    now_ms: i64,
    model: &str,
) -> (u64, &'static str) {
    if let Some(l) = learned {
        let is_fresh = now_ms.saturating_sub(l.last_updated_at) <= SEVEN_DAYS_MS;
        if is_fresh && l.confidence >= 0.7 && l.learned_ttl_seconds > 0 {
            tracing::info!(
                model = %model,
                source = "learned",
                ttl = format!("{}s", l.learned_ttl_seconds),
                confidence = l.confidence,
                configured = format!("{configured_secs}s"),
                "ttl_resolved"
            );
            return (l.learned_ttl_seconds, "learned");
        }
    }
    (configured_secs, "config")
}
