use crate::config::{layers, Config};
use crate::report;
use crate::session::key::project_hash;
use crate::session::store::SqliteStore;
use crate::ttl::TtlRegistry;
use crate::util::{
    canonicalize_project_path, default_config_path, ember_home, format_duration, now_unix_ms,
    parse_duration,
};
use anyhow::{bail, Result};
use std::path::Path;

pub fn list(project: &Path) -> Result<()> {
    let abs = canonicalize_project_path(project);
    let cfg = layers::resolve_config_from_paths(
        &ember_home(),
        &default_config_path(),
        &abs,
        "default",
        "",
    )?;
    let reg = TtlRegistry::from_config(&cfg.cache_ttl);
    println!(
        "Cache TTLs for {} (enabled: {})",
        abs.display(),
        reg.is_enabled()
    );
    println!("  default: {}", format_duration(reg.default_ttl()));
    for (pat, dur) in reg.entries() {
        println!("  {pat:<32} {}", format_duration(dur));
    }
    Ok(())
}

pub fn set(model: &str, duration: &str, project: &Path) -> Result<()> {
    // Validate duration immediately.
    parse_duration(duration)?;
    let abs = canonicalize_project_path(project);
    let ember_dir = abs.join(".ember");
    let cfg_path = ember_dir.join("config.toml");
    std::fs::create_dir_all(&ember_dir)?;

    let mut table: toml::map::Map<String, toml::Value> = if cfg_path.exists() {
        let raw = std::fs::read_to_string(&cfg_path)?;
        match toml::from_str::<toml::Value>(&raw)? {
            toml::Value::Table(t) => t,
            _ => bail!("project config root must be a TOML table"),
        }
    } else {
        toml::map::Map::new()
    };

    let ttl_entry = table
        .entry("cache_ttl")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    let ttl_tbl = ttl_entry
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("cache_ttl must be a table"))?;
    let models_entry = ttl_tbl
        .entry("models")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
    let models_tbl = models_entry
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("cache_ttl.models must be a table"))?;
    models_tbl.insert(model.to_string(), toml::Value::String(duration.to_string()));

    let rendered = toml::to_string_pretty(&table)?;
    std::fs::write(&cfg_path, rendered)?;
    println!(
        "Set cache_ttl.models.\"{model}\" = \"{duration}\" in {}",
        cfg_path.display()
    );
    Ok(())
}

pub fn suggest(project: &Path) -> Result<()> {
    let abs = canonicalize_project_path(project);
    let hash = project_hash(&abs.to_string_lossy());
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let reg = TtlRegistry::from_config(&cfg.cache_ttl);
    let suggestions = report::suggest_ttls(&store, &hash, &reg, now_unix_ms())?;

    if suggestions.is_empty() {
        println!(
            "No TTL updates suggested for {} (need more turn history or current TTLs match).",
            abs.display()
        );
        return Ok(());
    }

    println!("Suggested TTL updates (project: {}):", abs.display());
    for s in suggestions {
        println!(
            "  {}:  configured {}s, empirical {}s ({:.0}% miss at {})",
            s.model, s.configured_secs, s.empirical_secs, s.evidence_miss_pct, s.evidence_bucket
        );
        println!("  → run: ember ttl set {} {}s", s.model, s.empirical_secs);
    }
    Ok(())
}

pub fn learn(project: Option<&Path>) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash_filter = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let learned = crate::ttl_learning::run_learning_cycle(
        &store,
        &cfg.ttl_learning,
        hash_filter.as_deref(),
        now_unix_ms(),
    )?;
    if learned.is_empty() {
        println!("No models had sufficient turn history for TTL learning.");
        return Ok(());
    }
    println!("Learned {} model TTL(s):", learned.len());
    for l in learned {
        println!(
            "  {:<28} ttl={}s  confidence={:.2}  samples={}  hit_at={:.0}%  hit_above={:.0}%",
            l.model,
            l.learned_ttl_seconds,
            l.confidence,
            l.sample_count,
            l.hit_rate_at_ttl * 100.0,
            l.hit_rate_above_ttl * 100.0
        );
    }
    Ok(())
}

pub fn show_learned(project: Option<&Path>, json_out: bool) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash_filter = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let rows = crate::ttl_learning::list_learned_ttls(&store, hash_filter.as_deref())?;
    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    if rows.is_empty() {
        println!("No learned TTLs recorded yet. Run `ember ttl learn`.");
        return Ok(());
    }
    println!(
        "{:<16} {:<28} {:>6} {:>6} {:>8}",
        "Project", "Model", "TTL", "Conf", "Samples"
    );
    for l in rows {
        println!(
            "{:<16} {:<28} {:>5}s {:>6.2} {:>8}",
            &l.project_hash[..l.project_hash.len().min(12)],
            l.model,
            l.learned_ttl_seconds,
            l.confidence,
            l.sample_count
        );
    }
    Ok(())
}

pub fn apply_learned(project: &Path) -> Result<()> {
    let abs = canonicalize_project_path(project);
    let hash = project_hash(&abs.to_string_lossy());
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let rows = crate::ttl_learning::list_learned_ttls(&store, Some(&hash))?;
    let mut applied = 0usize;
    for l in rows {
        if l.confidence >= 0.7 && l.learned_ttl_seconds > 0 {
            let dur = format!("{}s", l.learned_ttl_seconds);
            set(&l.model, &dur, &abs)?;
            applied += 1;
        }
    }
    if applied == 0 {
        println!("No high-confidence (>= 0.70) learned TTLs available to apply.");
    }
    Ok(())
}

pub fn forget(model: &str, project: Option<&Path>) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let hash_filter = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let deleted = crate::ttl_learning::forget_model(&store, hash_filter.as_deref(), model)?;
    println!("Removed {deleted} learned TTL entry/entries for {model}.");
    Ok(())
}
