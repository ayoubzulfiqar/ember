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
