use crate::config::Config;
use crate::report;
use crate::session::key::project_hash;
use crate::session::store::SqliteStore;
use crate::util::{canonicalize_project_path, now_unix_ms, parse_duration};
use anyhow::{bail, Result};
use std::path::Path;

pub fn list(project: &Path, agent: Option<&str>, since: Option<&str>) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let abs = canonicalize_project_path(project);
    let hash = project_hash(&abs.to_string_lossy());
    let since_ms = match since {
        Some(s) => {
            let d = parse_duration(s)?;
            Some(now_unix_ms().saturating_sub(d.as_millis() as i64))
        }
        None => None,
    };

    let sessions = store.query_sessions(Some(&hash), agent, since_ms, 50, 0)?;
    if sessions.is_empty() {
        println!("No sessions found for {} (hash: {hash}).", abs.display());
        return Ok(());
    }
    println!(
        "{:<42} {:<12} {:>6} {:>9} {:>8} {:>9}",
        "Session ID", "Agent", "Turns", "Context", "Total$", "ColdMiss$"
    );
    for s in sessions {
        println!(
            "{:<42} {:<12} {:>6} {:>9} {:>8.2} {:>9.2}",
            s.id, s.agent, s.turn_count, s.context_tokens, s.total_cost_usd, s.cold_miss_usd
        );
    }
    Ok(())
}

pub fn show(id: &str) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let Some(s) = store.load_session(id)? else {
        bail!("session '{id}' not found");
    };
    let turns = store.query_session_turns(id, 20)?;
    let compactions = store.query_session_compactions(id)?;

    println!("Session: {}", s.id);
    println!("  Agent:          {}", s.agent);
    println!(
        "  Last model:     {}",
        s.last_model.as_deref().unwrap_or("-")
    );
    println!("  Turns:          {}", s.turn_count);
    println!("  Context tokens: {}", s.context_tokens);
    println!("  Total cost:     ${:.4}", s.total_cost_usd);
    println!("  Cold-miss cost: ${:.4}", s.cold_miss_usd);

    if !compactions.is_empty() {
        println!("\nCompactions ({}):", compactions.len());
        for c in compactions {
            println!(
                "  {} -> {} tokens (${:.4})",
                c.tokens_before, c.tokens_after, c.cost_usd
            );
        }
    }

    if !turns.is_empty() {
        println!("\nRecent turns ({}):", turns.len());
        for t in turns {
            println!(
                "  {} | {:<18} | pause={} | in={} cr={} out={} | ${:.4} (cold ${:.4}) | {}",
                t.route_decision,
                t.model_used,
                t.pause_seconds
                    .map(|p| format!("{p:.1}s"))
                    .unwrap_or_else(|| "-".into()),
                t.input_tokens,
                t.cache_read_tokens,
                t.output_tokens,
                t.cost_usd,
                t.cold_miss_usd,
                t.cache_prediction
            );
        }
    }
    Ok(())
}

pub fn cost(id: &str) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let Some(c) = report::session_cost(&store, id)? else {
        bail!("session '{id}' not found");
    };
    println!("Session: {}", c.session_id);
    println!("  Turns:           {}", c.turn_count);
    if c.unaccounted_turns > 0 {
        println!("  Unaccounted:     {} turn(s)", c.unaccounted_turns);
    }
    println!("  Total cost:      ${:.4}", c.total_usd);
    println!(
        "  Cold-miss cost:  ${:.4} ({:.1}%)",
        c.cold_miss_usd, c.cold_miss_pct
    );
    println!("  Compaction cost: ${:.4}", c.compaction_cost_usd);
    println!("  Keepalive cost:  ${:.4}", c.keepalive_cost_usd);
    println!(
        "  Tokens: fresh={} cache_read={} cache_create={} output={}",
        c.input_tokens, c.cache_read_tokens, c.cache_create_tokens, c.output_tokens
    );
    if let Ok(Some(breakdown)) = crate::subagent::query_subagent_cost_breakdown(&store, id) {
        if !breakdown.subagents.is_empty() {
            println!("\nSubagents ({}):", breakdown.subagents.len());
            for sub in &breakdown.subagents {
                println!(
                    "  {} | agent={} | depth={} | turns={} | ${:.4}",
                    sub.id, sub.agent, sub.depth, sub.turns, sub.cost_usd
                );
            }
            println!(
                "  Combined (self + subagents): ${:.4} (self ${:.4}, subagents ${:.4})",
                breakdown.combined_cost_usd, breakdown.self_cost_usd, breakdown.subagent_cost_usd
            );
        }
    }
    Ok(())
}
