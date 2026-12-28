use crate::config::Config;
use crate::session::key::project_hash;
use crate::session::store::SqliteStore;
use crate::util::{canonicalize_project_path, now_unix_ms};
use anyhow::Result;
use std::path::Path;

fn resolve_project_hash(input: &str) -> String {
    let path = Path::new(input);
    if path.exists() || input.contains('/') || input.contains('\\') || input == "." {
        let abs = canonicalize_project_path(path);
        project_hash(&abs.to_string_lossy())
    } else {
        input.to_string()
    }
}

pub fn status(project: Option<&Path>, json_out: bool) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash_filter = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let now_ms = now_unix_ms();
    let warmth_rows = store.query_prefix_warmth_summary(hash_filter.as_deref(), now_ms)?;
    let resp_stats = store.query_response_cache_stats(hash_filter.as_deref(), now_ms)?;

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "project_hash": hash_filter,
                "provider_cache": warmth_rows,
                "response_cache": resp_stats,
            }))?
        );
        return Ok(());
    }

    println!("=== Provider Cache (Prefix Warmth) ===");
    if warmth_rows.is_empty() {
        println!("  (no active warm prefixes tracked)");
    } else {
        println!(
            "  {:<16} {:<30} {:>6} {:>10}",
            "Provider", "Model", "Warm", "Total"
        );
        for r in &warmth_rows {
            println!(
                "  {:<16} {:<30} {:>6} {:>10}",
                r.provider, r.model, r.warm_count, r.total_count
            );
        }
    }

    println!("\n=== Ember Response Cache (Local Substitute) ===");
    println!("  Entries:   {}", resp_stats.entries);
    println!("  Size:      {} bytes", resp_stats.total_bytes);
    println!("  Hits:      {}", resp_stats.total_hits);
    Ok(())
}

pub fn clear(project: &str, all: bool) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash = resolve_project_hash(project);
    let deleted_resp = store.clear_response_cache(&hash)?;
    let deleted_warmth = if all {
        store.clear_prefix_warmth(&hash)?
    } else {
        0
    };
    if all {
        println!(
            "Cleared {deleted_resp} response cache entries and {deleted_warmth} prefix warmth records for project {hash}."
        );
    } else {
        println!("Cleared {deleted_resp} response cache entries for project {hash}.");
    }
    Ok(())
}

pub fn inspect(project: &str, json_out: bool) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash = resolve_project_hash(project);
    let now_ms = now_unix_ms();
    let entries = store.list_response_cache_entries(&hash, 50, 0)?;
    let warmth = store.query_project_prefix_warmth(&hash, now_ms)?;

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "project_hash": hash,
                "warm_prefixes": warmth,
                "response_cache_entries": entries,
            }))?
        );
        return Ok(());
    }

    println!("Project: {hash}");
    println!("\nWarm Prefixes ({}):", warmth.len());
    for w in &warmth {
        let remaining_s = ((w.warm_until - now_ms) / 1000).max(0);
        println!(
            "  {} | {}/{} | tokens={} | source={} | remaining={}s",
            &w.prefix_id[..w.prefix_id.len().min(12)],
            w.provider,
            w.model,
            w.tokens,
            w.source,
            remaining_s
        );
    }
    println!("\nResponse Cache Entries ({}):", entries.len());
    for e in &entries {
        println!(
            "  #{} | {}/{} | {} bytes | hits={} | expires_at={}",
            e.id, e.provider, e.model, e.response_bytes, e.hit_count, e.expires_at
        );
    }
    Ok(())
}
