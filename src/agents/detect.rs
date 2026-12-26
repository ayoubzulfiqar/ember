use crate::agents::specs::{AgentSpec, KNOWN_AGENTS};
use crate::util::expand_tilde;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct DetectedAgent {
    pub name: &'static str,
    pub detected: bool,
    pub auto_configurable: bool,
    pub supports_project_config: bool,
    pub config_path: Option<PathBuf>,
    pub is_project_scoped: bool,
    pub already_configured: bool,
}

pub fn detect_all(project_dir: &Path) -> Vec<DetectedAgent> {
    KNOWN_AGENTS
        .iter()
        .map(|spec| detect_one(spec, project_dir))
        .collect()
}

pub fn detect_one(spec: &'static AgentSpec, project_dir: &Path) -> DetectedAgent {
    let bin_found = spec.binaries.iter().any(|b| which_exists(b));
    let mut found_config: Option<(PathBuf, bool)> = None;

    for raw_path in spec.config_paths {
        let (path, is_project) = if raw_path.starts_with("~/") {
            (expand_tilde(raw_path), false)
        } else {
            (project_dir.join(raw_path), true)
        };
        if path.exists() {
            // Prefer project-scoped config if present.
            if is_project || found_config.is_none() {
                found_config = Some((path, is_project));
            }
        }
    }

    let already_configured = found_config
        .as_ref()
        .and_then(|(p, _)| std::fs::read_to_string(p).ok())
        .map(|s| {
            s.contains("127.0.0.1:8080")
                || s.contains("X-Ember-Agent")
                || s.contains("managed by ember")
        })
        .unwrap_or(false);

    let detected = bin_found || found_config.is_some();

    DetectedAgent {
        name: spec.name,
        detected,
        auto_configurable: spec.auto_configurable,
        supports_project_config: spec.supports_project_config,
        config_path: found_config.as_ref().map(|(p, _)| p.clone()),
        is_project_scoped: found_config
            .map(|(_, proj)| proj)
            .unwrap_or(spec.supports_project_config),
        already_configured,
    }
}

fn which_exists(binary: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return true;
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{binary}.exe"));
            if exe.is_file() {
                return true;
            }
        }
    }
    false
}
