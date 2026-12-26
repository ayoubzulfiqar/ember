use crate::agents::configure::{backup_path_for, ConfigReport};
use crate::util::{canonicalize_project_path, ember_home, expand_tilde};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const BUILTIN_MANIFESTS: &[(&str, &str)] = &[
    ("claude-code", include_str!("manifests/claude-code.toml")),
    ("codex-cli", include_str!("manifests/codex-cli.toml")),
    ("gemini-cli", include_str!("manifests/gemini-cli.toml")),
    ("opencode", include_str!("manifests/opencode.toml")),
    ("aider", include_str!("manifests/aider.toml")),
    ("continue", include_str!("manifests/continue.toml")),
    ("cline", include_str!("manifests/cline.toml")),
    ("cursor", include_str!("manifests/cursor.toml")),
    ("windsurf", include_str!("manifests/windsurf.toml")),
    ("hermes", include_str!("manifests/hermes.toml")),
    ("kilo", include_str!("manifests/kilo.toml")),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentManifest {
    pub agent: AgentMeta,
    #[serde(default)]
    pub config: Option<ManifestConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMeta {
    pub name: String,
    pub binary: String,
    #[serde(default)]
    pub detect_paths: Vec<String>,
    /// "auto" (default when `[config]` present), "wrap", or "manual".
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

impl AgentMeta {
    pub fn effective_mode(&self, has_config: bool) -> &str {
        if let Some(m) = &self.mode {
            return m.as_str();
        }
        if has_config {
            "auto"
        } else {
            "manual"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestConfig {
    /// "project" or "global"
    pub scope: String,
    /// Relative to project root (if scope == "project") or absolute / `~/` path.
    pub path: String,
    /// "json" or "toml"
    pub format: String,
    /// Dotted key paths -> value strings (supports `${PROXY_URL}`, `${PROJECT_PATH}`, `${SESSION_ID}`).
    #[serde(default)]
    pub entries: BTreeMap<String, String>,
}

pub fn user_manifests_dir() -> PathBuf {
    ember_home().join("agents.d")
}

/// Load built-in manifests merged with user manifests in `~/.ember/agents.d/*.toml`.
/// User manifests override built-in ones with the same `agent.name`.
pub fn load_all_manifests() -> Vec<AgentManifest> {
    let mut by_name: BTreeMap<String, AgentManifest> = BTreeMap::new();
    for (name, raw) in BUILTIN_MANIFESTS {
        match toml::from_str::<AgentManifest>(raw) {
            Ok(m) => {
                by_name.insert(m.agent.name.clone(), m);
            }
            Err(e) => {
                tracing::warn!(manifest = name, error = %e, "invalid built-in agent manifest");
            }
        }
    }

    let dir = user_manifests_dir();
    if dir.is_dir() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("toml") {
                    match load_manifest_file(&p) {
                        Ok(m) => {
                            by_name.insert(m.agent.name.clone(), m);
                        }
                        Err(e) => {
                            tracing::warn!(path = %p.display(), error = %e, "ignoring invalid user manifest");
                        }
                    }
                }
            }
        }
    }

    by_name.into_values().collect()
}

pub fn load_manifest_file(path: &Path) -> Result<AgentManifest> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read manifest {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("invalid TOML in manifest {}", path.display()))
}

pub fn apply_manifest(
    manifest: &AgentManifest,
    project_dir: &Path,
    proxy_url: &str,
    session_id: &str,
    dry_run: bool,
) -> Result<ConfigReport> {
    let Some(cfg) = &manifest.config else {
        return Ok(ConfigReport {
            agent: manifest.agent.name.clone(),
            path: None,
            action: manifest.agent.effective_mode(false).to_string(),
            backup: None,
            reason: manifest
                .agent
                .notes
                .clone()
                .unwrap_or_else(|| "use `ember wrap` or manual setup".into()),
            preview: None,
        });
    };

    let abs_project = canonicalize_project_path(project_dir);
    let target = if cfg.scope == "global" || cfg.path.starts_with("~/") {
        expand_tilde(&cfg.path)
    } else {
        abs_project.join(&cfg.path)
    };

    let render_val = |v: &str| -> String {
        v.replace("${PROXY_URL}", proxy_url)
            .replace("${PROJECT_PATH}", &abs_project.to_string_lossy())
            .replace("${SESSION_ID}", session_id)
    };

    let rendered = match cfg.format.to_ascii_lowercase().as_str() {
        "json" => {
            let mut root: JsonValue = if target.exists() {
                let raw = std::fs::read_to_string(&target)?;
                if raw.trim().is_empty() {
                    JsonValue::Object(serde_json::Map::new())
                } else {
                    serde_json::from_str(&raw)
                        .with_context(|| format!("invalid JSON in {}", target.display()))?
                }
            } else {
                JsonValue::Object(serde_json::Map::new())
            };
            for (dotted, raw_val) in &cfg.entries {
                set_json_dotted(&mut root, dotted, JsonValue::String(render_val(raw_val)));
            }
            serde_json::to_string_pretty(&root)?
        }
        "toml" => {
            let mut tbl: toml::map::Map<String, toml::Value> = if target.exists() {
                let raw = std::fs::read_to_string(&target)?;
                if raw.trim().is_empty() {
                    toml::map::Map::new()
                } else {
                    match toml::from_str::<toml::Value>(&raw)? {
                        toml::Value::Table(t) => t,
                        _ => bail!("TOML root in {} must be a table", target.display()),
                    }
                }
            } else {
                toml::map::Map::new()
            };
            for (dotted, raw_val) in &cfg.entries {
                set_toml_dotted(&mut tbl, dotted, toml::Value::String(render_val(raw_val)));
            }
            format!("# managed by ember\n{}", toml::to_string_pretty(&tbl)?)
        }
        other => bail!("unsupported manifest config format '{other}' (expected json or toml)"),
    };

    let existed = target.exists();
    let bak = if existed {
        Some(backup_path_for(&target))
    } else {
        None
    };

    if dry_run {
        return Ok(ConfigReport {
            agent: manifest.agent.name.clone(),
            path: Some(target),
            action: "dry-run".into(),
            backup: bak,
            reason: "dry run; no files modified".into(),
            preview: Some(rendered),
        });
    }

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(bak_path) = &bak {
        if !bak_path.exists() {
            std::fs::copy(&target, bak_path)?;
        }
    }
    std::fs::write(&target, rendered)?;

    Ok(ConfigReport {
        agent: manifest.agent.name.clone(),
        path: Some(target),
        action: if existed { "updated" } else { "created" }.into(),
        backup: bak,
        reason: "configured via manifest".into(),
        preview: None,
    })
}

fn set_json_dotted(root: &mut JsonValue, path: &str, value: JsonValue) {
    let parts: Vec<&str> = path.split('.').collect();
    let mut cur = root;
    for part in &parts[..parts.len().saturating_sub(1)] {
        if !cur.is_object() {
            *cur = JsonValue::Object(serde_json::Map::new());
        }
        cur = cur
            .as_object_mut()
            .unwrap()
            .entry((*part).to_string())
            .or_insert_with(|| JsonValue::Object(serde_json::Map::new()));
    }
    if let Some(last) = parts.last() {
        if !cur.is_object() {
            *cur = JsonValue::Object(serde_json::Map::new());
        }
        cur.as_object_mut()
            .unwrap()
            .insert((*last).to_string(), value);
    }
}

fn set_toml_dotted(root: &mut toml::map::Map<String, toml::Value>, path: &str, value: toml::Value) {
    let parts: Vec<&str> = path.split('.').collect();
    let mut cur = root;
    for part in &parts[..parts.len().saturating_sub(1)] {
        let entry = cur
            .entry((*part).to_string())
            .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
        if !entry.is_table() {
            *entry = toml::Value::Table(toml::map::Map::new());
        }
        cur = entry.as_table_mut().unwrap();
    }
    if let Some(last) = parts.last() {
        cur.insert((*last).to_string(), value);
    }
}

/// Build a manifest TOML from a template name (`openai-compatible`, `anthropic-compatible`, `custom-json`, `custom-toml`).
pub fn manifest_from_template(
    name: &str,
    template: &str,
    config_path: &str,
    base_url_key: &str,
) -> Result<String> {
    let content = match template {
        "openai-compatible" | "anthropic-compatible" => format!(
            "[agent]\nname = \"{name}\"\nbinary = \"{name}\"\ndetect_paths = [\"~/.{name}/\"]\nmode = \"wrap\"\n"
        ),
        "custom-json" => format!(
            "[agent]\nname = \"{name}\"\nbinary = \"{name}\"\ndetect_paths = [\"~/.{name}/\"]\n\n[config]\nscope = \"project\"\npath = \"{config_path}\"\nformat = \"json\"\n\n[config.entries]\n\"{base_url_key}\" = \"${{PROXY_URL}}\"\n\"headers.X-Ember-Project\" = \"${{PROJECT_PATH}}\"\n\"headers.X-Ember-Agent\" = \"{name}\"\n\"headers.X-Ember-Session\" = \"${{SESSION_ID}}\"\n"
        ),
        "custom-toml" => format!(
            "[agent]\nname = \"{name}\"\nbinary = \"{name}\"\ndetect_paths = [\"~/.{name}/\"]\n\n[config]\nscope = \"project\"\npath = \"{config_path}\"\nformat = \"toml\"\n\n[config.entries]\n\"{base_url_key}\" = \"${{PROXY_URL}}\"\n\"headers.X-Ember-Project\" = \"${{PROJECT_PATH}}\"\n\"headers.X-Ember-Agent\" = \"{name}\"\n\"headers.X-Ember-Session\" = \"${{SESSION_ID}}\"\n"
        ),
        other => bail!(
            "unknown template '{other}' (expected openai-compatible, anthropic-compatible, custom-json, or custom-toml)"
        ),
    };
    Ok(content)
}

#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredAgent {
    pub name: String,
    pub category: String, // "standard" | "unregistered" | "wrap"
    pub location: String,
    pub note: String,
}

/// Scan PATH, `~/`, and `~/.config/` for LLM agent binaries and config directories.
pub fn discover_system_agents() -> Vec<DiscoveredAgent> {
    let mut results = Vec::new();
    let manifests = load_all_manifests();
    let known_names: std::collections::HashSet<String> =
        manifests.iter().map(|m| m.agent.name.clone()).collect();

    for m in &manifests {
        let bin = which_path(&m.agent.binary);
        let dir = m
            .agent
            .detect_paths
            .iter()
            .map(|p| expand_tilde(p))
            .find(|p| p.exists());
        if bin.is_none() && dir.is_none() {
            continue;
        }
        let loc = dir
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| bin.as_ref().map(|p| p.display().to_string()))
            .unwrap_or_default();
        let mode = m.agent.effective_mode(m.config.is_some());
        let (category, note) = match mode {
            "auto" => (
                "standard",
                m.config
                    .as_ref()
                    .map(|c| format!("auto-config via {}", c.path))
                    .unwrap_or_default(),
            ),
            "wrap" => (
                "wrap",
                m.agent
                    .notes
                    .clone()
                    .unwrap_or_else(|| format!("use: ember wrap {}", m.agent.binary)),
            ),
            _ => (
                "unregistered",
                m.agent
                    .notes
                    .clone()
                    .unwrap_or_else(|| "manual setup or ember agent register".into()),
            ),
        };
        results.push(DiscoveredAgent {
            name: m.agent.name.clone(),
            category: category.into(),
            location: loc,
            note,
        });
    }

    // Check common extra env-var CLI tools
    for tool in ["llm", "sgpt", "mods"] {
        if !known_names.contains(tool) {
            if let Some(p) = which_path(tool) {
                results.push(DiscoveredAgent {
                    name: tool.into(),
                    category: "wrap".into(),
                    location: p.display().to_string(),
                    note: format!("use: ember wrap {tool}"),
                });
            }
        }
    }

    // Heuristic scan of `~/.config/*` for unknown directories holding config files with `base_url` / `api_key`.
    if let Some(home) = dirs::home_dir() {
        let cfg_root = home.join(".config");
        if let Ok(entries) = std::fs::read_dir(&cfg_root) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if known_names.contains(&name)
                    || matches!(
                        name.as_str(),
                        "systemd" | "gtk-3.0" | "gtk-4.0" | "pulse" | "ibus"
                    )
                {
                    continue;
                }
                if dir_looks_like_agent(&p) {
                    results.push(DiscoveredAgent {
                        name,
                        category: "unregistered".into(),
                        location: p.display().to_string(),
                        note: "no manifest — run: ember agent register".into(),
                    });
                }
            }
        }
    }

    results
}

fn dir_looks_like_agent(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !(fname.ends_with(".json")
            || fname.ends_with(".jsonc")
            || fname.ends_with(".toml")
            || fname.ends_with(".yaml")
            || fname.ends_with(".yml"))
        {
            continue;
        }
        if let Ok(meta) = p.metadata() {
            if meta.len() > 256 * 1024 {
                continue;
            }
        }
        if let Ok(text) = std::fs::read_to_string(&p) {
            if text.contains("base_url") || text.contains("baseURL") || text.contains("api_key") {
                return true;
            }
        }
    }
    false
}

pub fn which_path(binary: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{binary}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}
