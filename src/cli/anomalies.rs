use crate::anomalies;
use crate::config::Config;
use crate::session::key::project_hash;
use crate::session::store::SqliteStore;
use crate::util::canonicalize_project_path;
use anyhow::{bail, Result};
use std::path::Path;

pub fn list(project: Option<&Path>, limit: i64, json_out: bool) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash_filter = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let rows = anomalies::list_anomalies(&store, hash_filter.as_deref(), limit)?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No anomalies recorded.");
        return Ok(());
    }
    println!(
        "{:<5} {:<7} {:<16} {:<14} Details",
        "ID", "Sev", "Kind", "Metric"
    );
    for a in rows {
        println!(
            "{:<5} {:<7} {:<16} {:<14} {}",
            a.id.unwrap_or(0),
            a.severity,
            a.kind,
            a.metric,
            a.details
        );
    }
    Ok(())
}

pub fn show(id: i64) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let Some(a) = anomalies::get_anomaly(&store, id)? else {
        bail!("anomaly #{id} not found");
    };
    println!("{}", serde_json::to_string_pretty(&a)?);
    Ok(())
}

pub fn clear(project: Option<&Path>) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash_filter = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let deleted = anomalies::clear_anomalies(&store, hash_filter.as_deref())?;
    println!("Cleared {deleted} anomaly record(s).");
    Ok(())
}
