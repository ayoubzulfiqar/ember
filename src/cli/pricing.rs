use crate::config::Config;
use crate::util::default_config_path;
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::path::Path;

pub fn show(config_path: Option<&Path>) -> Result<()> {
    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let source = if target.exists() {
        target.display().to_string()
    } else {
        "compiled defaults".to_string()
    };
    let cfg = Config::load(Some(&target))?;
    println!("Pricing table (source: {source}, USD per 1M tokens):\n");
    println!(
        "  {:<32} {:>8} {:>10} {:>12} {:>8}  Provider",
        "Model", "Input", "CacheRead", "CacheCreate", "Output"
    );
    for (model, p) in &cfg.pricing {
        println!(
            "  {:<32} {:>8.3} {:>10.3} {:>12.3} {:>8.3}  {}",
            model,
            p.input,
            p.cache_read,
            p.cache_create,
            p.output,
            p.provider_type.as_deref().unwrap_or("-")
        );
    }
    Ok(())
}

pub fn update_from_file(from_file: &Path, config_path: Option<&Path>) -> Result<()> {
    let raw = std::fs::read_to_string(from_file)
        .with_context(|| format!("failed to read pricing file {}", from_file.display()))?;
    let incoming: BTreeMap<String, crate::config::PricingEntry> = serde_json::from_str(&raw)
        .context("pricing JSON must be a map of model -> pricing entry")?;
    if incoming.is_empty() {
        bail!("pricing file contains no entries");
    }

    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let mut table: toml::map::Map<String, toml::Value> = if target.exists() {
        let existing = std::fs::read_to_string(&target)?;
        match toml::from_str::<toml::Value>(&existing)? {
            toml::Value::Table(t) => t,
            _ => bail!("config root must be a TOML table"),
        }
    } else {
        toml::map::Map::new()
    };

    let pricing_tbl = table
        .entry("pricing")
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .context("[pricing] must be a TOML table")?;

    let count = incoming.len();
    for (model, entry) in incoming {
        if !entry.input.is_finite()
            || entry.input < 0.0
            || !entry.cache_read.is_finite()
            || entry.cache_read < 0.0
            || !entry.cache_create.is_finite()
            || entry.cache_create < 0.0
            || !entry.output.is_finite()
            || entry.output < 0.0
        {
            bail!("invalid negative/non-finite pricing for '{model}'");
        }
        let mut m = toml::map::Map::new();
        m.insert("input".into(), toml::Value::Float(entry.input));
        m.insert("cache_read".into(), toml::Value::Float(entry.cache_read));
        m.insert(
            "cache_create".into(),
            toml::Value::Float(entry.cache_create),
        );
        m.insert("output".into(), toml::Value::Float(entry.output));
        if let Some(pt) = entry.provider_type {
            m.insert("provider_type".into(), toml::Value::String(pt));
        }
        pricing_tbl.insert(model, toml::Value::Table(m));
    }

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&target, toml::to_string_pretty(&table)?)?;
    println!("Updated {count} pricing entries in {}", target.display());
    Ok(())
}
