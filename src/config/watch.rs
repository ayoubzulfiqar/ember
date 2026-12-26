use crate::config::ConfigStore;
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Returns true only for `.toml` config files, explicitly ignoring `.bak`, `.tmp`, `.swp`, etc.
pub fn is_config_file_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.ends_with(".bak")
        || name.ends_with(".ember-bak")
        || name.ends_with(".tmp")
        || name.ends_with(".swp")
        || name.ends_with('~')
    {
        return false;
    }
    name.ends_with(".toml")
}

/// Start watching config files (via their parent directories) for changes.
/// Only events touching target `.toml` config files trigger a reload.
pub fn start_watcher(
    store: Arc<ConfigStore>,
    watch_paths: Vec<&Path>,
) -> Option<RecommendedWatcher> {
    let targets: HashSet<PathBuf> = watch_paths.iter().map(|p| p.to_path_buf()).collect();
    let target_names: HashSet<String> = watch_paths
        .iter()
        .filter(|p| is_config_file_path(p))
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()))
        .collect();
    let store_cb = Arc::clone(&store);
    let mut watcher = match notify::recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res {
            if !matches!(
                event.kind,
                notify::EventKind::Modify(_)
                    | notify::EventKind::Create(_)
                    | notify::EventKind::Remove(_)
            ) {
                return;
            }
            let matches_target = event.paths.iter().any(|p| {
                is_config_file_path(p)
                    && (targets.contains(p)
                        || p.file_name()
                            .map(|n| target_names.contains(n.to_string_lossy().as_ref()))
                            .unwrap_or(false))
            });
            if !matches_target {
                return;
            }
            if let Err(e) = store_cb.reload() {
                tracing::warn!(error = %e, "config reload rejected; keeping previous config");
            }
        }
    }) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "failed to create config watcher");
            return None;
        }
    };

    for path in watch_paths {
        let target = if path.is_dir() {
            path.to_path_buf()
        } else if let Some(parent) = path.parent() {
            if parent.exists() {
                parent.to_path_buf()
            } else {
                continue;
            }
        } else {
            continue;
        };
        if let Err(e) = watcher.watch(&target, RecursiveMode::NonRecursive) {
            tracing::warn!(path = %target.display(), error = %e, "failed to watch config path");
        }
    }

    Some(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_watcher_filters_bak_and_non_toml() {
        assert!(is_config_file_path(Path::new(
            "/home/u/.ember/default-config.toml"
        )));
        assert!(is_config_file_path(Path::new("/repo/.ember/config.toml")));
        assert!(is_config_file_path(Path::new(
            "/repo/.ember/agents/claude-code.toml"
        )));
        assert!(!is_config_file_path(Path::new(
            "/repo/.ember/config.toml.bak"
        )));
        assert!(!is_config_file_path(Path::new(
            "/repo/.ember/config.toml.ember-bak"
        )));
        assert!(!is_config_file_path(Path::new(
            "/repo/.ember/config.toml.tmp"
        )));
        assert!(!is_config_file_path(Path::new(
            "/repo/.ember/config.toml.swp"
        )));
        assert!(!is_config_file_path(Path::new("/tmp/out.txt")));
    }
}
