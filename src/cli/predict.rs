use crate::config::Config;
use crate::prediction;
use crate::session::key::project_hash;
use crate::session::store::SqliteStore;
use crate::util::canonicalize_project_path;
use anyhow::Result;
use std::path::Path;

pub fn status(project: Option<&Path>, json_out: bool) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash_filter = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let rows = prediction::query_recent_predictions(&store, hash_filter.as_deref(), 20)?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    println!(
        "Pause prediction enabled: {} (min_confidence: {:.2})",
        cfg.prediction.enabled, cfg.prediction.min_confidence
    );
    if rows.is_empty() {
        println!("No recorded pause predictions yet.");
        return Ok(());
    }
    for r in rows {
        println!(
            "  {} | predicted={:.0}s | confidence={:.2}",
            r["session_id"].as_str().unwrap_or("-"),
            r["predicted_seconds"].as_f64().unwrap_or(0.0),
            r["confidence"].as_f64().unwrap_or(0.0),
        );
    }
    Ok(())
}
