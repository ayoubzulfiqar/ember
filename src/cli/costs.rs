use crate::cli::validation::{self, ConsoleTotals};
use crate::config::Config;
use crate::report;
use crate::session::key::project_hash;
use crate::session::store::{ProviderTotals, SqliteStore};
use crate::util::{canonicalize_project_path, now_unix_ms, parse_duration};
use anyhow::{bail, Context, Result};
use serde_json::json;
use std::path::Path;

pub fn compare(provider: &str, from_console_file: &Path) -> Result<()> {
    let raw = std::fs::read_to_string(from_console_file).with_context(|| {
        format!(
            "failed to read console export {}",
            from_console_file.display()
        )
    })?;
    let console: ConsoleTotals =
        serde_json::from_str(&raw).context("console export JSON parse error")?;

    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let since_24h = now_unix_ms().saturating_sub(24 * 3600 * 1000);
    let ember_totals = store
        .query_provider_totals(since_24h, Some(provider))?
        .into_iter()
        .next()
        .unwrap_or_else(|| ProviderTotals {
            provider: provider.to_string(),
            ..Default::default()
        });

    let cmp = validation::compare_totals(provider, ember_totals, console);
    let saved = validation::save_cross_check(provider, &cmp)?;
    print!("{}", validation::format_comparison(&cmp));
    println!("Saved to: {}", saved.display());
    Ok(())
}

pub fn attribution(project: &Path, since: &str, group_by: &str, format: &str) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let abs = canonicalize_project_path(project);
    let abs_str = abs.to_string_lossy().to_string();
    let hash = project_hash(&abs_str);
    let since_dur = parse_duration(since)?;
    let now_ms = now_unix_ms();

    match group_by {
        "pause_bucket" => {
            let rows = report::attribution_pause_bucket(&store, &hash, since_dur, now_ms)?;
            if format == "json" {
                let total_usd: f64 = rows.iter().map(|r| r.total_usd).sum();
                let cold_miss_usd: f64 = rows.iter().map(|r| r.cold_miss_usd).sum();
                let overhead_pct = if total_usd > 0.0 {
                    (cold_miss_usd / total_usd) * 100.0
                } else {
                    0.0
                };
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "project": abs_str,
                        "hash": hash,
                        "group_by": "pause_bucket",
                        "rows": rows,
                        "total_usd": total_usd,
                        "cold_miss_usd": cold_miss_usd,
                        "cold_miss_pct": overhead_pct,
                    }))?
                );
            } else {
                print!(
                    "{}",
                    report::format_pause_bucket_table(&abs_str, &hash, &rows)
                );
            }
        }
        "model" => {
            let rows = report::attribution_by_model(&store, &hash, since_dur, now_ms)?;
            if format == "json" {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "project": abs_str,
                        "hash": hash,
                        "group_by": "model",
                        "rows": rows,
                    }))?
                );
            } else {
                print!("{}", report::format_model_table(&abs_str, &hash, &rows));
            }
        }
        "session" => {
            let rows = report::attribution_by_session(&store, &hash, since_dur, now_ms)?;
            if format == "json" {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "project": abs_str,
                        "hash": hash,
                        "group_by": "session",
                        "rows": rows,
                    }))?
                );
            } else {
                print!("{}", report::format_session_table(&abs_str, &hash, &rows));
            }
        }
        other => {
            bail!("unsupported --group-by '{other}' (expected pause_bucket, model, or session)")
        }
    }
    Ok(())
}
