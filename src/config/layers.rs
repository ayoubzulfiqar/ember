use crate::config::{load_fragment, Config};
use crate::util::ember_home;
use dashmap::DashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

type LayerKey = (PathBuf, String, String);

struct CachedEntry {
    config: Arc<Config>,
    files: Vec<(PathBuf, Option<SystemTime>)>,
}

/// Caches 6-layer resolved configs keyed by `(project_dir, agent, model)`
/// and invalidates entries when any backing file's mtime changes.
pub struct LayerCache {
    entries: DashMap<LayerKey, CachedEntry>,
    global_home: PathBuf,
}

impl Default for LayerCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LayerCache {
    pub fn new() -> Self {
        Self {
            entries: DashMap::new(),
            global_home: ember_home(),
        }
    }

    pub fn with_global_home(global_home: PathBuf) -> Self {
        Self {
            entries: DashMap::new(),
            global_home,
        }
    }

    pub fn invalidate_all(&self) {
        self.entries.clear();
    }

    pub fn resolve(
        &self,
        base: &Config,
        global_config_path: &Path,
        project_dir: &Path,
        agent: &str,
        model: &str,
    ) -> Arc<Config> {
        let key = (
            project_dir.to_path_buf(),
            agent.to_string(),
            model.to_string(),
        );

        if let Some(existing) = self.entries.get(&key) {
            let stale = existing
                .files
                .iter()
                .any(|(path, mtime)| file_mtime(path) != *mtime);
            if !stale {
                return Arc::clone(&existing.config);
            }
        }

        let paths = layer_paths(
            &self.global_home,
            global_config_path,
            project_dir,
            agent,
            model,
        );
        let global_exists = file_mtime(global_config_path).is_some();
        let mut merged = if global_exists {
            Config::default()
        } else {
            base.clone()
        };
        let mut snapshots = Vec::with_capacity(paths.len());

        for path in paths {
            let mtime = file_mtime(&path);
            if mtime.is_some() {
                match load_fragment(&path) {
                    Ok(frag) => {
                        merged.apply_fragment(&frag);
                    }
                    Err(e) => {
                        tracing::warn!(path = %path.display(), error = %e, "ignoring invalid config layer");
                    }
                }
            }
            snapshots.push((path, mtime));
        }

        if let Err(e) = merged.validate() {
            tracing::warn!(
                project = %project_dir.display(),
                agent = agent,
                model = model,
                error = %e,
                "layered config failed validation; falling back to base config"
            );
            let arc = Arc::new(base.clone());
            self.entries.insert(
                key,
                CachedEntry {
                    config: Arc::clone(&arc),
                    files: snapshots,
                },
            );
            return arc;
        }

        let arc = Arc::new(merged);
        self.entries.insert(
            key,
            CachedEntry {
                config: Arc::clone(&arc),
                files: snapshots,
            },
        );
        arc
    }
}

/// Ordered list of layer 2..6 config file paths (layer 1 is compiled defaults).
pub fn layer_paths(
    global_home: &Path,
    global_config_path: &Path,
    project_dir: &Path,
    agent: &str,
    model: &str,
) -> Vec<PathBuf> {
    let mut paths = vec![global_config_path.to_path_buf()];
    if valid_layer_component(agent) {
        paths.push(global_home.join("agents").join(format!("{agent}.toml")));
    }
    let project_config = project_dir.join(".ember");
    paths.push(project_config.join("config.toml"));
    if valid_layer_component(agent) {
        paths.push(project_config.join("agents").join(format!("{agent}.toml")));
    }

    // Check both flat and nested provider/model filenames for valid components.
    if model.split('/').all(valid_layer_component) {
        let sanitized = model.replace('/', "__");
        let nested = format!("{model}.toml");
        let flat = format!("{sanitized}.toml");
        paths.push(project_config.join("models").join(nested));
        if sanitized != model {
            paths.push(project_config.join("models").join(flat));
        }
    }

    paths
}

/// Resolve config directly from disk across all 6 layers (used by CLI and tests).
pub fn resolve_config_from_paths(
    global_home: &Path,
    global_config_path: &Path,
    project_dir: &Path,
    agent: &str,
    model: &str,
) -> anyhow::Result<Config> {
    let mut cfg = Config::default();
    for path in layer_paths(global_home, global_config_path, project_dir, agent, model) {
        if path.exists() {
            let frag = load_fragment(&path)?;
            cfg.apply_fragment(&frag);
        }
    }
    cfg.validate()?;
    Ok(cfg)
}

fn valid_layer_component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}
