use crate::config::{load_fragment, Config, EffectiveConfig};
use crate::util::ember_home;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::Mutex;

const MAX_ENTRIES: usize = 512;
const CHECK_INTERVAL: Duration = Duration::from_secs(1);
const REFRESH_SHARDS: usize = 16;

type LayerKey = (PathBuf, String, String);
type FileState = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

#[derive(Clone)]
struct CachedEntry {
    settings: Arc<EffectiveConfig>,
    base: Arc<EffectiveConfig>,
    files: Arc<FileState>,
    checked_at: Instant,
}

/// Resolved project settings and their compiled TTL rules.
pub struct LayerCache {
    entries: RwLock<HashMap<LayerKey, CachedEntry>>,
    global_home: PathBuf,
    refresh_locks: [Arc<Mutex<()>>; REFRESH_SHARDS],
}

impl Default for LayerCache {
    fn default() -> Self {
        Self::new()
    }
}

impl LayerCache {
    pub fn new() -> Self {
        Self::with_global_home(ember_home())
    }

    pub fn with_global_home(global_home: PathBuf) -> Self {
        Self {
            entries: RwLock::new(HashMap::new()),
            global_home,
            refresh_locks: std::array::from_fn(|_| Arc::new(Mutex::new(()))),
        }
    }

    pub fn invalidate_all(&self) {
        self.entries.write().clear();
    }

    /// Resolve immediately from disk for synchronous callers.
    pub fn resolve(
        &self,
        base: &Config,
        global_config_path: &Path,
        project_dir: &Path,
        agent: &str,
        model: &str,
    ) -> Arc<Config> {
        if global_config_path.is_file() {
            return resolve_config_from_paths(
                &self.global_home,
                global_config_path,
                project_dir,
                agent,
                model,
            )
            .map(Arc::new)
            .unwrap_or_else(|_| Arc::new(base.clone()));
        }
        self.resolve_now(base, project_dir, agent, model)
    }

    pub(super) fn resolve_now(
        &self,
        base: &Config,
        project: &Path,
        agent: &str,
        model: &str,
    ) -> Arc<Config> {
        let files = self.files_for(&(project.to_owned(), agent.to_owned(), model.to_owned()));
        Arc::new(merge_layers(base, &files).unwrap_or_else(|_| base.clone()))
    }

    pub(super) async fn resolve_request(
        self: &Arc<Self>,
        base: Arc<EffectiveConfig>,
        project: &Path,
        agent: &str,
        model: &str,
    ) -> Arc<EffectiveConfig> {
        let key = (project.to_path_buf(), agent.to_owned(), model.to_owned());
        let cached = self.lookup(&key, &base);
        let mut hasher = DefaultHasher::new();
        if let Some(entry) = cached {
            if entry.checked_at.elapsed() >= CHECK_INTERVAL {
                key.hash(&mut hasher);
                let shard = hasher.finish() as usize % REFRESH_SHARDS;
                if let Ok(guard) = Arc::clone(&self.refresh_locks[shard]).try_lock_owned() {
                    let layers = Arc::clone(self);
                    tokio::task::spawn_blocking(move || {
                        let _guard = guard;
                        layers.refresh(base, key);
                    });
                }
            }
            return entry.settings;
        }

        key.hash(&mut hasher);
        let shard = hasher.finish() as usize % REFRESH_SHARDS;
        let guard = Arc::clone(&self.refresh_locks[shard]).lock_owned().await;
        if let Some(entry) = self.lookup(&key, &base) {
            return entry.settings;
        }

        let layers = Arc::clone(self);
        let fallback = Arc::clone(&base);
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            layers.refresh(base, key)
        })
        .await
        .unwrap_or(fallback)
    }

    fn lookup(&self, key: &LayerKey, base: &Arc<EffectiveConfig>) -> Option<CachedEntry> {
        self.entries
            .read()
            .get(key)
            .filter(|entry| Arc::ptr_eq(&entry.base, base))
            .cloned()
    }

    fn files_for(&self, (project, agent, model): &LayerKey) -> FileState {
        layer_paths(&self.global_home, Path::new(""), project, agent, model)
            .into_iter()
            .skip(1)
            .map(|path| {
                let stamp = std::fs::metadata(&path)
                    .ok()
                    .and_then(|metadata| Some((metadata.modified().ok()?, metadata.len())));
                (path, stamp)
            })
            .collect()
    }

    fn refresh(&self, base: Arc<EffectiveConfig>, key: LayerKey) -> Arc<EffectiveConfig> {
        let previous = self.lookup(&key, &base);
        let files = self.files_for(&key);
        let settings = match &previous {
            Some(previous) if previous.files.as_ref() == &files => Arc::clone(&previous.settings),
            _ if files.iter().all(|(_, stamp)| stamp.is_none()) => Arc::clone(&base),
            _ => match merge_layers(&base.config, &files) {
                Ok(config) => Arc::new(EffectiveConfig::new(config)),
                Err(error) => {
                    tracing::warn!(%error, project = %key.0.display(), "keeping previous effective config");
                    previous.map_or_else(|| Arc::clone(&base), |entry| entry.settings)
                }
            },
        };

        let mut entries = self.entries.write();
        if !entries.contains_key(&key) && entries.len() >= MAX_ENTRIES {
            if let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, entry)| entry.checked_at)
                .map(|(key, _)| key.clone())
            {
                entries.remove(&oldest);
            }
        }
        entries.insert(
            key,
            CachedEntry {
                settings: Arc::clone(&settings),
                base,
                files: Arc::new(files),
                checked_at: Instant::now(),
            },
        );
        settings
    }
}

fn merge_layers(base: &Config, files: &FileState) -> anyhow::Result<Config> {
    let mut merged = base.clone();
    for (path, stamp) in files {
        if stamp.is_some() {
            merged.apply_fragment(&load_fragment(path)?);
        }
    }
    merged.validate()?;
    Ok(merged)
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
