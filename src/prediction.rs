use crate::session::store::SqliteStore;
use anyhow::Result;
use dashmap::DashMap;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;

const MAX_RECENT_PAUSES: usize = 32;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PausePrediction {
    pub predicted_seconds: f64,
    pub confidence: f64,
    pub sample_count: usize,
}

impl PausePrediction {
    /// Format for `X-Ember-Next-Pause-Prediction` header.
    pub fn to_header_value(&self) -> String {
        format!(
            "{:.0}s (confidence: {:.2})",
            self.predicted_seconds.round(),
            self.confidence
        )
    }
}

/// Lock-free statistical pause predictor (zero LLM calls).
#[derive(Clone, Default)]
pub struct PausePredictor {
    session_pauses: Arc<DashMap<String, VecDeque<f64>>>,
    agent_pauses: Arc<DashMap<String, VecDeque<f64>>>,
    hour_pauses: Arc<DashMap<u8, VecDeque<f64>>>,
}

impl PausePredictor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Observe a real inter-turn pause (in seconds).
    pub fn observe(&self, session_id: &str, agent: &str, pause_seconds: f64, now_ms: i64) {
        if !pause_seconds.is_finite() || pause_seconds < 0.0 || pause_seconds > 86_400.0 {
            return;
        }
        push_bounded(&self.session_pauses, session_id.to_string(), pause_seconds);
        push_bounded(&self.agent_pauses, agent.to_string(), pause_seconds);
        let hour = ((now_ms / 3_600_000).rem_euclid(24)) as u8;
        push_bounded(&self.hour_pauses, hour, pause_seconds);
    }

    /// Predict the next pause for `(session_id, agent)` at `now_ms`.
    /// Uses weighted average of:
    /// - session recent pauses (weight 0.15 → 0.60 scaled by sample count)
    /// - agent typical pauses (0.25)
    /// - time-of-day baseline (0.15)
    /// - last pause (0.10)
    pub fn predict(&self, session_id: &str, agent: &str, now_ms: i64) -> Option<PausePrediction> {
        let sess_vals: Vec<f64> = self
            .session_pauses
            .get(session_id)
            .map(|q| q.iter().copied().collect())
            .unwrap_or_default();
        let agent_vals: Vec<f64> = self
            .agent_pauses
            .get(agent)
            .map(|q| q.iter().copied().collect())
            .unwrap_or_default();
        let hour = ((now_ms / 3_600_000).rem_euclid(24)) as u8;
        let hour_vals: Vec<f64> = self
            .hour_pauses
            .get(&hour)
            .map(|q| q.iter().copied().collect())
            .unwrap_or_default();

        let total_samples = sess_vals.len() + agent_vals.len() + hour_vals.len();
        if total_samples == 0 {
            return None;
        }

        let mut weighted_sum = 0.0;
        let mut weight_total = 0.0;

        let session_has_history = !sess_vals.is_empty();
        if session_has_history {
            let sess_mean = mean(&sess_vals);
            let sess_weight = (0.15 + 0.45 * (sess_vals.len() as f64 / 10.0).min(1.0)).min(0.60);
            weighted_sum += sess_mean * sess_weight;
            weight_total += sess_weight;

            if let Some(&last) = sess_vals.last() {
                weighted_sum += last * 0.10;
                weight_total += 0.10;
            }
        }
        if !agent_vals.is_empty() {
            weighted_sum += mean(&agent_vals) * 0.25;
            weight_total += 0.25;
        }
        if !hour_vals.is_empty() {
            weighted_sum += mean(&hour_vals) * 0.15;
            weight_total += 0.15;
        }

        if weight_total <= 0.0 {
            return None;
        }

        let predicted_seconds = weighted_sum / weight_total;
        let confidence =
            (total_samples as f64 / 50.0).min(1.0) * if session_has_history { 1.0 } else { 0.6 };

        Some(PausePrediction {
            predicted_seconds,
            confidence,
            sample_count: total_samples,
        })
    }

    /// Adaptive keepalive decision based on predicted next pause and model TTL.
    /// - Skip keepalive if `predicted_seconds > ttl * 1.5` (cache will be cold anyway)
    /// - Schedule keepalive if `predicted_seconds < ttl * 0.8`
    pub fn should_keepalive(
        prediction: Option<PausePrediction>,
        ttl_secs: f64,
        min_confidence: f64,
    ) -> bool {
        let Some(p) = prediction else {
            return true;
        };
        if p.confidence < min_confidence {
            return true;
        }
        if p.predicted_seconds > ttl_secs * 1.5 {
            return false;
        }
        true
    }
}

fn push_bounded<K: Eq + std::hash::Hash>(map: &DashMap<K, VecDeque<f64>>, key: K, val: f64) {
    let mut entry = map.entry(key).or_default();
    if entry.len() >= MAX_RECENT_PAUSES {
        entry.pop_front();
    }
    entry.push_back(val);
}

fn mean(vals: &[f64]) -> f64 {
    if vals.is_empty() {
        0.0
    } else {
        vals.iter().sum::<f64>() / vals.len() as f64
    }
}

pub fn record_prediction(
    store: &SqliteStore,
    session_id: &str,
    project_hash: &str,
    agent: &str,
    pred: PausePrediction,
    now_ms: i64,
) -> Result<()> {
    let conn = store.pool().get()?;
    conn.execute(
        "INSERT INTO pause_predictions (session_id, project_hash, agent, predicted_seconds, actual_seconds, confidence, ts)
         VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6)",
        params![
            session_id,
            project_hash,
            agent,
            pred.predicted_seconds,
            pred.confidence,
            now_ms
        ],
    )?;
    Ok(())
}

pub fn query_recent_predictions(
    store: &SqliteStore,
    project_hash: Option<&str>,
    limit: i64,
) -> Result<Vec<serde_json::Value>> {
    let conn = store.pool().get()?;
    let mut stmt = conn.prepare(
        "SELECT session_id, project_hash, agent, predicted_seconds, actual_seconds, confidence, ts
         FROM pause_predictions
         WHERE (?1 IS NULL OR project_hash = ?1)
         ORDER BY ts DESC
         LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![project_hash, limit], |r| {
            Ok(serde_json::json!({
                "session_id": r.get::<_, String>(0)?,
                "project_hash": r.get::<_, String>(1)?,
                "agent": r.get::<_, String>(2)?,
                "predicted_seconds": r.get::<_, f64>(3)?,
                "actual_seconds": r.get::<_, Option<f64>>(4)?,
                "confidence": r.get::<_, f64>(5)?,
                "ts": r.get::<_, i64>(6)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
