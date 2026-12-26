use crate::agents::specs::{find_spec, HeaderMechanism};
use crate::util::{canonicalize_project_path, expand_tilde};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct ConfigReport {
    pub agent: String,
    pub path: Option<PathBuf>,
    pub action: String,
    pub backup: Option<PathBuf>,
    pub reason: String,
    pub preview: Option<String>,
}

pub fn backup_path_for(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".ember-bak");
    PathBuf::from(name)
}

pub fn configure_agent(
    agent_name: &str,
    project_dir: &Path,
    proxy_url: &str,
    dry_run: bool,
) -> Result<ConfigReport> {
    let Some(spec) = find_spec(agent_name) else {
        bail!("unknown agent '{agent_name}'");
    };
    if !spec.auto_configurable {
        return Ok(ConfigReport {
            agent: agent_name.to_string(),
            path: None,
            action: "manual".to_string(),
            backup: None,
            reason: format!("Agent '{agent_name}' requires manual setup (see README)."),
            preview: None,
        });
    }

    let abs_project = canonicalize_project_path(project_dir);
    let abs_str = abs_project.to_string_lossy();

    match agent_name {
        "claude-code" => {
            let target = abs_project.join(".claude").join("settings.local.json");
            let mut root: Value = read_json_or_empty(&target)?;
            let env = root
                .as_object_mut()
                .context("settings JSON root must be an object")?
                .entry("env")
                .or_insert_with(|| json!({}));
            let env_obj = env
                .as_object_mut()
                .context("settings JSON 'env' must be an object")?;
            env_obj.insert("ANTHROPIC_BASE_URL".into(), json!(proxy_url));
            let session_line = match std::env::var("CLAUDE_SESSION_ID") {
                Ok(sid) if !sid.trim().is_empty() => format!("\nX-Ember-Session: {sid}"),
                _ => "\nX-Ember-Session: ${CLAUDE_SESSION_ID}".to_string(),
            };
            env_obj.insert(
                "ANTHROPIC_CUSTOM_HEADERS".into(),
                json!(format!(
                    "X-Ember-Project: {abs_str}\nX-Ember-Agent: claude-code{session_line}"
                )),
            );
            let rendered = serde_json::to_string_pretty(&root)?;
            write_with_backup(agent_name, &target, &rendered, dry_run)
        }
        "codex-cli" => {
            let target = abs_project.join(".codex").join("config.toml");
            let write_sibling = |dry: bool| -> Result<ConfigReport> {
                let sibling = abs_project.join(".codex").join(".ember.toml");
                let mut ember_tbl = toml::map::Map::new();
                ember_tbl.insert("base_url".into(), toml::Value::String(proxy_url.into()));
                let mut ht = toml::map::Map::new();
                ht.insert(
                    "X-Ember-Project".into(),
                    toml::Value::String(abs_str.to_string()),
                );
                ht.insert(
                    "X-Ember-Agent".into(),
                    toml::Value::String("codex-cli".into()),
                );
                ember_tbl.insert("headers".into(), toml::Value::Table(ht));
                let rendered = format!(
                    "# managed by ember\n{}",
                    toml::to_string_pretty(&ember_tbl)?
                );
                let mut report = write_with_backup(agent_name, &sibling, &rendered, dry)?;
                report.reason = "Codex CLI config schema unrecognized. Wrote .ember.toml — add 'include = [\".ember.toml\"]' to .codex/config.toml manually.".into();
                Ok(report)
            };

            let mut table = match read_toml_or_empty(&target) {
                Ok(t) => t,
                Err(_) => return write_sibling(dry_run),
            };
            table.insert("base_url".into(), toml::Value::String(proxy_url.into()));
            let headers = table
                .entry("headers")
                .or_insert_with(|| toml::Value::Table(toml::map::Map::new()));
            if let toml::Value::Table(ht) = headers {
                ht.insert(
                    "X-Ember-Project".into(),
                    toml::Value::String(abs_str.to_string()),
                );
                ht.insert(
                    "X-Ember-Agent".into(),
                    toml::Value::String("codex-cli".into()),
                );
            } else {
                return write_sibling(dry_run);
            }
            let rendered = format!("# managed by ember\n{}", toml::to_string_pretty(&table)?);
            write_with_backup(agent_name, &target, &rendered, dry_run)
        }
        "gemini-cli" => {
            let target = expand_tilde("~/.gemini/config.toml");
            let mut table = read_toml_or_empty(&target)?;
            table.insert("base_url".into(), toml::Value::String(proxy_url.into()));
            let rendered = format!("# managed by ember\n{}", toml::to_string_pretty(&table)?);
            let mut report = write_with_backup(agent_name, &target, &rendered, dry_run)?;
            report.reason =
                "For per-project tracking with Gemini CLI, run: export EMBER_PROJECT=$(pwd)".into();
            Ok(report)
        }
        "opencode" => {
            let target = abs_project.join(".opencode").join("config.json");
            let mut root: Value = read_json_or_empty(&target)?;
            let obj = root
                .as_object_mut()
                .context("opencode config JSON root must be an object")?;
            obj.insert("base_url".into(), json!(proxy_url));
            let headers = obj.entry("headers").or_insert_with(|| json!({}));
            if let Some(hobj) = headers.as_object_mut() {
                hobj.insert("X-Ember-Project".into(), json!(abs_str));
                hobj.insert("X-Ember-Agent".into(), json!("opencode"));
            }
            let rendered = serde_json::to_string_pretty(&root)?;
            write_with_backup(agent_name, &target, &rendered, dry_run)
        }
        _ => {
            let _ = HeaderMechanism::None;
            bail!("agent '{agent_name}' has no auto-config writer");
        }
    }
}

/// Restore backup or remove ember-created config file for a single agent.
pub fn disable_agent(agent_name: &str, project_dir: &Path) -> Result<ConfigReport> {
    let abs_project = canonicalize_project_path(project_dir);
    let target = match agent_name {
        "claude-code" => abs_project.join(".claude").join("settings.local.json"),
        "codex-cli" => abs_project.join(".codex").join("config.toml"),
        "gemini-cli" => expand_tilde("~/.gemini/config.toml"),
        "opencode" => abs_project.join(".opencode").join("config.json"),
        _ => {
            return Ok(ConfigReport {
                agent: agent_name.to_string(),
                path: None,
                action: "skipped".to_string(),
                backup: None,
                reason: "manual agent".to_string(),
                preview: None,
            })
        }
    };
    restore_or_clean(&target, agent_name)
}

/// Restore all known agent backups under `project_dir` (plus global gemini config if backed up).
pub fn restore_all_backups(project_dir: &Path) -> Result<Vec<ConfigReport>> {
    let mut reports = Vec::new();
    for agent in ["claude-code", "codex-cli", "opencode", "gemini-cli"] {
        let abs_project = canonicalize_project_path(project_dir);
        let target = match agent {
            "claude-code" => abs_project.join(".claude").join("settings.local.json"),
            "codex-cli" => abs_project.join(".codex").join("config.toml"),
            "opencode" => abs_project.join(".opencode").join("config.json"),
            "gemini-cli" => expand_tilde("~/.gemini/config.toml"),
            _ => continue,
        };
        let bak = backup_path_for(&target);
        if bak.exists() {
            reports.push(restore_or_clean(&target, agent)?);
        } else if target.exists() {
            if let Ok(content) = std::fs::read_to_string(&target) {
                if content.contains("managed by ember") || content.contains("X-Ember-Agent") {
                    reports.push(restore_or_clean(&target, agent)?);
                }
            }
        }
    }
    Ok(reports)
}

fn restore_or_clean(target: &Path, agent_name: &str) -> Result<ConfigReport> {
    let bak = backup_path_for(target);
    if bak.exists() {
        std::fs::copy(&bak, target).with_context(|| {
            format!(
                "failed to restore backup {} -> {}",
                bak.display(),
                target.display()
            )
        })?;
        std::fs::remove_file(&bak)?;
        Ok(ConfigReport {
            agent: agent_name.to_string(),
            path: Some(target.to_path_buf()),
            action: "restored".to_string(),
            backup: Some(bak),
            reason: "restored from backup".to_string(),
            preview: None,
        })
    } else if target.exists() {
        std::fs::remove_file(target)?;
        Ok(ConfigReport {
            agent: agent_name.to_string(),
            path: Some(target.to_path_buf()),
            action: "removed".to_string(),
            backup: None,
            reason: "removed ember-created config".to_string(),
            preview: None,
        })
    } else {
        Ok(ConfigReport {
            agent: agent_name.to_string(),
            path: Some(target.to_path_buf()),
            action: "none".to_string(),
            backup: None,
            reason: "nothing to restore".to_string(),
            preview: None,
        })
    }
}

fn read_json_or_empty(path: &Path) -> Result<Value> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse JSON in {}", path.display()))
}

fn read_toml_or_empty(path: &Path) -> Result<toml::map::Map<String, toml::Value>> {
    if !path.exists() {
        return Ok(toml::map::Map::new());
    }
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read {}", path.display()))?;
    if raw.trim().is_empty() {
        return Ok(toml::map::Map::new());
    }
    let val: toml::Value = toml::from_str(&raw)
        .with_context(|| format!("failed to parse TOML in {}", path.display()))?;
    match val {
        toml::Value::Table(t) => Ok(t),
        _ => bail!("TOML root in {} must be a table", path.display()),
    }
}

fn write_with_backup(
    agent_name: &str,
    target: &Path,
    content: &str,
    dry_run: bool,
) -> Result<ConfigReport> {
    let existed = target.exists();
    let bak = if existed {
        Some(backup_path_for(target))
    } else {
        None
    };

    if dry_run {
        return Ok(ConfigReport {
            agent: agent_name.to_string(),
            path: Some(target.to_path_buf()),
            action: "dry-run".to_string(),
            backup: bak,
            reason: "dry run; no files modified".to_string(),
            preview: Some(content.to_string()),
        });
    }

    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(bak_path) = &bak {
        if !bak_path.exists() {
            std::fs::copy(target, bak_path)?;
        }
    }
    std::fs::write(target, content)?;
    Ok(ConfigReport {
        agent: agent_name.to_string(),
        path: Some(target.to_path_buf()),
        action: if existed { "updated" } else { "created" }.to_string(),
        backup: bak,
        reason: "configured".to_string(),
        preview: None,
    })
}
