use crate::util::canonicalize_project_path;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Hash, Eq, PartialEq)]
pub struct SessionKey {
    pub project_hash: Arc<str>,
    pub agent: Arc<str>,
    pub conversation_id: Arc<str>,
}

impl SessionKey {
    pub fn new(project_hash: &str, agent: &str, conversation_id: &str) -> Self {
        Self {
            project_hash: Arc::from(project_hash),
            agent: Arc::from(agent),
            conversation_id: Arc::from(conversation_id),
        }
    }

    pub fn to_storage_id(&self) -> String {
        format!(
            "{}:{}:{}",
            self.project_hash, self.agent, self.conversation_id
        )
    }
}

/// Hash a project path (canonicalized, trailing slash stripped) to 16 lowercase hex chars.
pub fn project_hash(path: &str) -> String {
    let canon = canonicalize_project_path(Path::new(path));
    hash_canonical_project(&canon)
}

fn hash_canonical_project(project: &Path) -> String {
    let raw = project.to_string_lossy();
    let trimmed = raw.trim_end_matches('/');
    let mut h = Sha256::new();
    h.update(trimmed.as_bytes());
    hex::encode(&h.finalize()[..8])
}

/// Resolve `(project_hash, project_path)` from header, `EMBER_PROJECT` env, or `"default"`.
pub fn resolve_project(header: Option<&str>) -> (String, PathBuf) {
    if let Some(h) = header.map(str::trim).filter(|s| !s.is_empty()) {
        let canon = canonicalize_project_path(Path::new(h));
        let hash = hash_canonical_project(&canon);
        return (hash, canon);
    }
    if let Ok(env_proj) = std::env::var("EMBER_PROJECT") {
        let trimmed = env_proj.trim();
        if !trimmed.is_empty() {
            let canon = canonicalize_project_path(Path::new(trimmed));
            let hash = hash_canonical_project(&canon);
            return (hash, canon);
        }
    }
    default_project()
}

pub(crate) fn default_project() -> (String, PathBuf) {
    let default_path = PathBuf::from("default");
    let mut h = Sha256::new();
    h.update(b"default");
    let hash = hex::encode(&h.finalize()[..8]);
    (hash, default_path)
}

/// Resolve agent name from header, `EMBER_AGENT` env, or `"default"`.
pub fn resolve_agent(header: Option<&str>) -> String {
    if let Some(h) = header.map(str::trim).filter(|s| !s.is_empty()) {
        return h.to_string();
    }
    if let Ok(env_agent) = std::env::var("EMBER_AGENT") {
        let trimmed = env_agent.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "default".to_string()
}
