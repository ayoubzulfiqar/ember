use crate::config::{deprecated_warnings_in_toml, layers, migrate_deprecated_toml, Config};
use crate::util::{canonicalize_project_path, default_config_path, ember_home};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub fn validate(config_path: Option<&Path>) -> Result<()> {
    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    if target.exists() {
        let raw = std::fs::read_to_string(&target)
            .with_context(|| format!("failed to read {}", target.display()))?;
        for w in deprecated_warnings_in_toml(&raw) {
            eprintln!("WARN {w} ({})", target.display());
        }
    }
    let _cfg = Config::load(Some(&target))?;
    println!("✓ Config is valid ({}).", target.display());
    Ok(())
}

pub fn migrate(project: &Path, config_path: Option<&Path>) -> Result<()> {
    let mut targets: Vec<PathBuf> = Vec::new();
    if let Some(p) = config_path {
        targets.push(p.to_path_buf());
    } else {
        let abs = canonicalize_project_path(project);
        let proj_cfg = abs.join(".ember").join("config.toml");
        if proj_cfg.exists() {
            targets.push(proj_cfg);
        }
        let global_cfg = default_config_path();
        if global_cfg.exists() && !targets.contains(&global_cfg) {
            targets.push(global_cfg);
        }
    }

    if targets.is_empty() {
        println!("No config files found to migrate.");
        return Ok(());
    }

    let mut total_changes = 0usize;
    for path in targets {
        if !path.exists() {
            continue;
        }
        let raw = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        let (migrated, count) = migrate_deprecated_toml(&raw);
        if count == 0 {
            println!("  {} (already up to date)", path.display());
            continue;
        }
        let bak_path = PathBuf::from(format!("{}.bak", path.display()));
        std::fs::copy(&path, &bak_path)
            .with_context(|| format!("failed to write backup {}", bak_path.display()))?;
        std::fs::write(&path, migrated)
            .with_context(|| format!("failed to write migrated config {}", path.display()))?;
        println!(
            "✓ Migrated {} ({count} replacement(s), backup at {})",
            path.display(),
            bak_path.display()
        );
        total_changes += count;
    }
    if total_changes == 0 {
        println!("No deprecated keys found.");
    }
    Ok(())
}

pub fn show(project: &Path) -> Result<()> {
    let abs = canonicalize_project_path(project);
    let cfg = layers::resolve_config_from_paths(
        &ember_home(),
        &default_config_path(),
        &abs,
        "default",
        "",
    )?
    .redacted();
    println!("{}", toml::to_string_pretty(&cfg)?);
    Ok(())
}
