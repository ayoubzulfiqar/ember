use crate::session::store::SqliteStore;
use anyhow::Result;
use dashmap::DashMap;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;

const RECENT_SESSION_WINDOW_MS: i64 = 15_000;
const TEMPORAL_WINDOW_MS: i64 = 60_000;
const MIN_CONTENT_OVERLAP_CHARS: usize = 100;
const MAX_SNIPPET_CHARS: usize = 4_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParentDetection {
    pub parent_session_id: String,
    pub depth: i64,
    pub method: &'static str, // "header" | "temporal_content" | "rapid_fire"
}

#[derive(Debug, Clone)]
struct RecentActivity {
    session_id: String,
    agent: String,
    created_at_ms: i64,
    last_turn_ms: i64,
    depth: i64,
    /// In-memory only (never persisted to disk): trailing text from parent's last response.
    last_response_snippet: String,
}

/// In-memory tracker for parent-child subagent session detection.
/// Prompt/response snippets live strictly in memory and are bounded to `MAX_SNIPPET_CHARS`.
#[derive(Clone, Default)]
pub struct SubagentTracker {
    recent: Arc<DashMap<String, VecDeque<RecentActivity>>>, // keyed by project_hash
}

impl SubagentTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Detect if a newly created session is a subagent of an existing session.
    /// Priority:
    /// 1. Explicit `X-Ember-Parent-Session` header
    /// 2. Temporal + content heuristic (within 60s, same project+agent, >=100 chars overlap)
    /// 3. Rapid-fire heuristic (>=2 sessions created within 15s in the same project)
    pub fn detect_parent(
        &self,
        explicit_header: Option<&str>,
        project_hash: &str,
        agent: &str,
        session_id: &str,
        request_body: &Value,
        now_ms: i64,
    ) -> Option<ParentDetection> {
        if let Some(parent) = explicit_header.map(str::trim).filter(|s| !s.is_empty()) {
            let depth = self
                .find_activity(project_hash, parent)
                .map(|a| a.depth + 1)
                .unwrap_or(1);
            return Some(ParentDetection {
                parent_session_id: parent.to_string(),
                depth,
                method: "header",
            });
        }

        let user_text =
            crate::response_cache::first_user_message_text(request_body).unwrap_or_default();

        let activities: Vec<RecentActivity> = self
            .recent
            .get(project_hash)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();

        // 2. Temporal + content heuristic
        if user_text.len() >= MIN_CONTENT_OVERLAP_CHARS {
            for a in activities.iter().rev() {
                if a.session_id == session_id || a.agent != agent {
                    continue;
                }
                if now_ms.saturating_sub(a.last_turn_ms) > TEMPORAL_WINDOW_MS {
                    continue;
                }
                if has_overlap(
                    &a.last_response_snippet,
                    &user_text,
                    MIN_CONTENT_OVERLAP_CHARS,
                ) {
                    return Some(ParentDetection {
                        parent_session_id: a.session_id.clone(),
                        depth: a.depth + 1,
                        method: "temporal_content",
                    });
                }
            }
        }

        // 3. Rapid-fire heuristic (>=2 existing sessions created within 15s)
        let recent_burst: Vec<&RecentActivity> = activities
            .iter()
            .filter(|a| {
                a.session_id != session_id
                    && now_ms.saturating_sub(a.created_at_ms) <= RECENT_SESSION_WINDOW_MS
            })
            .collect();
        if recent_burst.len() >= 2 {
            let root = recent_burst[0];
            return Some(ParentDetection {
                parent_session_id: root.session_id.clone(),
                depth: root.depth + 1,
                method: "rapid_fire",
            });
        }

        None
    }

    /// Record session creation / turn completion metadata in memory.
    pub fn record_activity(
        &self,
        project_hash: &str,
        agent: &str,
        session_id: &str,
        now_ms: i64,
        depth: i64,
        response_snippet: Option<&str>,
    ) {
        let mut queue = self.recent.entry(project_hash.to_string()).or_default();
        // Prune entries older than 5 minutes.
        while let Some(front) = queue.front() {
            if now_ms.saturating_sub(front.last_turn_ms) > 300_000 {
                queue.pop_front();
            } else {
                break;
            }
        }
        let clipped = response_snippet.map(|s| {
            if s.len() > MAX_SNIPPET_CHARS {
                s[s.len() - MAX_SNIPPET_CHARS..].to_string()
            } else {
                s.to_string()
            }
        });
        if let Some(existing) = queue.iter_mut().find(|a| a.session_id == session_id) {
            existing.last_turn_ms = now_ms;
            if let Some(snip) = clipped {
                existing.last_response_snippet = snip;
            }
            return;
        }
        if queue.len() >= 64 {
            queue.pop_front();
        }
        queue.push_back(RecentActivity {
            session_id: session_id.to_string(),
            agent: agent.to_string(),
            created_at_ms: now_ms,
            last_turn_ms: now_ms,
            depth,
            last_response_snippet: clipped.unwrap_or_default(),
        });
    }

    fn find_activity(&self, project_hash: &str, session_id: &str) -> Option<RecentActivity> {
        self.recent
            .get(project_hash)?
            .iter()
            .find(|a| a.session_id == session_id)
            .cloned()
    }
}

/// Check if any contiguous slice of `min_len` bytes from `parent_text` appears in `child_text`.
fn has_overlap(parent_text: &str, child_text: &str, min_len: usize) -> bool {
    if parent_text.len() < min_len || child_text.len() < min_len {
        return false;
    }
    let step = 16usize;
    let mut start = 0usize;
    while start + min_len <= parent_text.len() {
        let mut s = start;
        while s < parent_text.len() && !parent_text.is_char_boundary(s) {
            s += 1;
        }
        let mut e = (s + min_len).min(parent_text.len());
        while e < parent_text.len() && !parent_text.is_char_boundary(e) {
            e += 1;
        }
        if e - s >= min_len && child_text.contains(&parent_text[s..e]) {
            return true;
        }
        start += step;
    }
    false
}

/// Persist subagent parent linkage on an existing session row.
pub fn link_subagent(
    store: &SqliteStore,
    session_id: &str,
    parent_session_id: &str,
    depth: i64,
) -> Result<()> {
    let conn = store.pool().get()?;
    conn.execute(
        "UPDATE sessions SET parent_session_id = ?2, is_subagent = 1, subagent_depth = ?3 WHERE id = ?1",
        params![session_id, parent_session_id, depth],
    )?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentCostBreakdown {
    pub session_id: String,
    pub self_cost_usd: f64,
    pub subagent_cost_usd: f64,
    pub combined_cost_usd: f64,
    pub subagents: Vec<SubagentEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubagentEntry {
    pub id: String,
    pub agent: String,
    pub depth: i64,
    pub turns: i64,
    pub cost_usd: f64,
}

/// Aggregate a session's cost including all child subagent sessions.
pub fn query_subagent_cost_breakdown(
    store: &SqliteStore,
    parent_session_id: &str,
) -> Result<Option<SubagentCostBreakdown>> {
    let Some(parent_cost) = store.query_session_cost(parent_session_id)? else {
        return Ok(None);
    };
    let conn = store.pool().get()?;
    let mut stmt = conn.prepare(
        "SELECT id, agent, COALESCE(subagent_depth, 1), turn_count, total_cost_usd
         FROM sessions
         WHERE parent_session_id = ?1
         ORDER BY created_at ASC",
    )?;
    let subagents: Vec<SubagentEntry> = stmt
        .query_map(params![parent_session_id], |r| {
            Ok(SubagentEntry {
                id: r.get(0)?,
                agent: r.get(1)?,
                depth: r.get(2)?,
                turns: r.get(3)?,
                cost_usd: r.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let subagent_cost_usd: f64 = subagents.iter().map(|s| s.cost_usd).sum();
    Ok(Some(SubagentCostBreakdown {
        session_id: parent_session_id.to_string(),
        self_cost_usd: parent_cost.total_usd,
        subagent_cost_usd,
        combined_cost_usd: parent_cost.total_usd + subagent_cost_usd,
        subagents,
    }))
}
