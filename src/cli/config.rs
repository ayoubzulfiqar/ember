use crate::config::{layers, Config};
use crate::util::{canonicalize_project_path, default_config_path, ember_home};
use anyhow::Result;
use std::path::Path;

pub fn validate(config_path: Option<&Path>) -> Result<()> {
    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let _cfg = Config::load(Some(&target))?;
    println!("✓ Config is valid ({}).", target.display());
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
