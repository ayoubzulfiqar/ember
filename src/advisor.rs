use crate::config::Config;
use crate::session::store::SqliteStore;
use crate::ttl::TtlRegistry;
use crate::ttl_learning;
use anyhow::Result;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Suggestion {
    pub severity: &'static str, // "HIGH" | "MEDIUM" | "LOW"
    pub title: String,
    pub why: String,
    pub impact_usd_monthly: f64,
    pub command: String,
    pub docs_link: String,
}

/// Evaluate all 8 advisor rules against a project's telemetry and config (zero LLM calls).
pub fn generate_suggestions(
    store: &SqliteStore,
    cfg: &Config,
    project_hash: &str,
    now_ms: i64,
) -> Result<Vec<Suggestion>> {
    let mut out = Vec::new();
    let window_30d_ms = now_ms.saturating_sub(30i64 * 24 * 3600 * 1000);
    let summary = store.query_window_totals(Some(project_hash), window_30d_ms)?;
    let ttl_reg = TtlRegistry::from_config(&cfg.cache_ttl);

    // 1. Cold-miss > 30% + routing off -> enable routing
    if summary.turns > 0 && summary.cold_miss_pct > 30.0 && cfg.routing.strategy != "cache_aware" {
        out.push(Suggestion {
            severity: "HIGH",
            title: "Enable cache-aware routing".into(),
            why: format!(
                "Cold-miss overhead is {:.1}% of spend (${:.2}) with routing set to '{}'.",
                summary.cold_miss_pct, summary.cold_miss_usd, cfg.routing.strategy
            ),
            impact_usd_monthly: (summary.cold_miss_usd * 0.5).max(0.01),
            command: "ember init --project .".into(),
            docs_link: "docs/cache-layers.md".into(),
        });
    }

    // 2. Learned TTL differs from config by > 20% + confidence > 0.7 -> update TTL
    if let Ok(learned) = ttl_learning::list_learned_ttls(store, Some(project_hash)) {
        for l in learned {
            if l.confidence >= 0.7 && l.learned_ttl_seconds > 0 {
                let configured = ttl_reg.for_model(&l.model).as_secs().max(1);
                let diff =
                    (l.learned_ttl_seconds as f64 - configured as f64).abs() / configured as f64;
                if diff > 0.20 {
                    out.push(Suggestion {
                        severity: "HIGH",
                        title: format!("Update TTL for {}", l.model),
                        why: format!(
                            "Learned TTL is {}s (confidence {:.2}), differing from configured {}s by {:.0}%.",
                            l.learned_ttl_seconds,
                            l.confidence,
                            configured,
                            diff * 100.0
                        ),
                        impact_usd_monthly: (summary.cold_miss_usd * 0.3).max(0.01),
                        command: format!("ember ttl set {} {}s", l.model, l.learned_ttl_seconds),
                        docs_link: "docs/learning.md".into(),
                    });
                }
            }
        }
    }

    let conn = store.pool().get()?;

    // 3. Session > 80K tokens + compaction off -> enable compaction
    let max_ctx: i64 = conn.query_row(
        "SELECT COALESCE(MAX(context_tokens), 0) FROM sessions WHERE project_hash = ?1",
        params![project_hash],
        |r| r.get(0),
    )?;
    if max_ctx > 80_000 && !cfg.compaction.enabled {
        out.push(Suggestion {
            severity: "MEDIUM",
            title: "Enable context compaction for long sessions".into(),
            why: format!(
                "Largest tracked session reached {max_ctx} tokens while compaction is disabled."
            ),
            impact_usd_monthly: (summary.total_usd * 0.15).max(0.01),
            command: "Set [compaction] enabled = true in .ember/config.toml".into(),
            docs_link: "docs/config.md".into(),
        });
    }

    // 4. Fragile session derivation > 20 turns -> set X-Ember-Session
    if summary.fragile_derivation_turns > 20 {
        out.push(Suggestion {
            severity: "MEDIUM",
            title: "Send explicit X-Ember-Session header".into(),
            why: format!(
                "{} turns used fragile body-hash session derivation, which can split sessions and lose cache hits.",
                summary.fragile_derivation_turns
            ),
            impact_usd_monthly: (summary.cold_miss_usd * 0.15).max(0.01),
            command: "ember wrap <agent>".into(),
            docs_link: "docs/agents.md".into(),
        });
    }

    // 5. Subagents > 30% of cost + parent tracking off -> enable
    let subagent_cost: f64 = conn.query_row(
        "SELECT COALESCE(SUM(total_cost_usd), 0.0) FROM sessions
         WHERE project_hash = ?1 AND COALESCE(is_subagent, 0) = 1",
        params![project_hash],
        |r| r.get(0),
    )?;
    let total_session_cost: f64 = conn.query_row(
        "SELECT COALESCE(SUM(total_cost_usd), 0.0) FROM sessions WHERE project_hash = ?1",
        params![project_hash],
        |r| r.get(0),
    )?;
    if total_session_cost > 0.0
        && (subagent_cost / total_session_cost) > 0.30
        && cfg.routing.subagent.model_override.is_none()
    {
        out.push(Suggestion {
            severity: "MEDIUM",
            title: "Configure subagent model override".into(),
            why: format!(
                "Subagents account for {:.1}% of session cost (${:.2} / ${:.2}).",
                (subagent_cost / total_session_cost) * 100.0,
                subagent_cost,
                total_session_cost
            ),
            impact_usd_monthly: (subagent_cost * 0.25).max(0.01),
            command: "Set [routing.subagent] model_override in .ember/config.toml".into(),
            docs_link: "docs/subagents.md".into(),
        });
    }

    // 6. Anthropic > 50K + keepalive off -> enable
    let anthropic_max_ctx: i64 = conn.query_row(
        "SELECT COALESCE(MAX(context_tokens), 0) FROM sessions
         WHERE project_hash = ?1 AND last_provider = 'anthropic'",
        params![project_hash],
        |r| r.get(0),
    )?;
    if anthropic_max_ctx > 50_000 && !cfg.keepalive.enabled {
        out.push(Suggestion {
            severity: "HIGH",
            title: "Enable Anthropic keepalive".into(),
            why: format!(
                "Anthropic session reached {anthropic_max_ctx} tokens with keepalive disabled (~50,000x win ratio)."
            ),
            impact_usd_monthly: (summary.cold_miss_usd * 0.6).max(0.01),
            command: "Set [keepalive] enabled = true in .ember/config.toml".into(),
            docs_link: "docs/cache-layers.md".into(),
        });
    }

    // 7. No cross-check in 30d -> run ember costs compare
    let crosscheck_dir = crate::util::ember_home().join("validation");
    let recent_crosscheck = std::fs::read_dir(&crosscheck_dir)
        .ok()
        .is_some_and(|entries| {
            entries.flatten().any(|e| {
                e.metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age < Duration::from_secs(30 * 24 * 3600))
            })
        });
    if !recent_crosscheck {
        out.push(Suggestion {
            severity: "LOW",
            title: "Run a billing cross-check".into(),
            why: "No validation or billing cross-check recorded in the last 30 days.".into(),
            impact_usd_monthly: 0.0,
            command: "ember costs compare --provider <p> --from-console-file <path>".into(),
            docs_link: "docs/validation.md".into(),
        });
    }

    // 8. Pricing > 60d old -> update
    let cfg_path = crate::util::default_config_path();
    let pricing_stale = std::fs::metadata(&cfg_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > Duration::from_secs(60 * 24 * 3600));
    if pricing_stale || !cfg_path.exists() {
        out.push(Suggestion {
            severity: "LOW",
            title: "Verify model pricing table".into(),
            why: "Config pricing table has not been refreshed in over 60 days (or uses compiled defaults).".into(),
            impact_usd_monthly: 0.0,
            command: "ember pricing show".into(),
            docs_link: "docs/advisor.md".into(),
        });
    }

    // Prewarm net savings summary (Phase H.2)
    let (prewarm_count, prewarm_useful, prewarm_cost): (i64, i64, f64) = conn.query_row(
        "SELECT COUNT(*),
                COALESCE(SUM(CASE WHEN useful = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(cost_usd), 0.0)
         FROM prewarm_events WHERE project_hash = ?1 AND ts >= ?2",
        params![project_hash, window_30d_ms],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if prewarm_count > 0 {
        let rate = prewarm_useful as f64 / prewarm_count as f64;
        out.push(Suggestion {
            severity: "LOW",
            title: format!("Pre-warming effectiveness: {:.0}% useful", rate * 100.0),
            why: format!(
                "{prewarm_useful}/{prewarm_count} pre-warm pings were followed by a cache hit (cost ${prewarm_cost:.4})."
            ),
            impact_usd_monthly: 0.0,
            command: "ember cache status".into(),
            docs_link: "docs/cache-layers.md".into(),
        });
    }

    // Sort HIGH -> MEDIUM -> LOW, then by descending impact.
    out.sort_by(|a, b| {
        severity_rank(b.severity)
            .cmp(&severity_rank(a.severity))
            .then_with(|| {
                b.impact_usd_monthly
                    .partial_cmp(&a.impact_usd_monthly)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    Ok(out)
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "HIGH" => 3,
        "MEDIUM" => 2,
        _ => 1,
    }
}
