use super::manifest;
use super::rollback::{self, Change, Format};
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
    rollback::sibling(path, ".ember-bak")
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
            write_with_backup(agent_name, &target, &rendered, dry_run, Format::Json)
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
                let mut report =
                    write_with_backup(agent_name, &sibling, &rendered, dry, Format::Toml)?;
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
            write_with_backup(agent_name, &target, &rendered, dry_run, Format::Toml)
        }
        "gemini-cli" => {
            let target = expand_tilde("~/.gemini/config.toml");
            let mut table = read_toml_or_empty(&target)?;
            table.insert("base_url".into(), toml::Value::String(proxy_url.into()));
            let rendered = format!("# managed by ember\n{}", toml::to_string_pretty(&table)?);
            let mut report =
                write_with_backup(agent_name, &target, &rendered, dry_run, Format::Toml)?;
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
            write_with_backup(agent_name, &target, &rendered, dry_run, Format::Json)
        }
        _ => {
            let _ = HeaderMechanism::None;
            bail!("agent '{agent_name}' has no auto-config writer");
        }
    }
}

/// Revert Ember's tracked edits for a single agent.
pub fn disable_agent(agent_name: &str, project_dir: &Path) -> Result<ConfigReport> {
    let targets = config_targets(project_dir);
    let mut fallback = None;
    let mut changed = None;
    for (name, target) in targets.into_iter().filter(|(name, _)| name == agent_name) {
        let report = restore_or_clean(&target, &name)?;
        if matches!(report.action.as_str(), "restored" | "removed") {
            changed = Some(report);
        } else if fallback.is_none() || report.backup.is_some() {
            fallback = Some(report);
        }
    }
    Ok(changed.or(fallback).unwrap_or_else(|| ConfigReport {
        agent: agent_name.to_string(),
        path: None,
        action: "skipped".into(),
        backup: None,
        reason: "agent has no configuration target".into(),
        preview: None,
    }))
}

/// Revert tracked Ember edits and report any old backups that need manual review.
pub fn restore_all_backups(project_dir: &Path) -> Result<Vec<ConfigReport>> {
    pending_rollbacks(project_dir)
        .into_iter()
        .map(|(agent, path)| restore_or_clean(&path, &agent))
        .collect()
}

pub fn pending_rollbacks(project_dir: &Path) -> Vec<(String, PathBuf)> {
    config_targets(project_dir)
        .into_iter()
        .filter(|(_, path)| ownership_path(path).exists() || backup_path_for(path).exists())
        .collect()
}

fn config_targets(project_dir: &Path) -> Vec<(String, PathBuf)> {
    let project = canonicalize_project_path(project_dir);
    let mut targets = vec![
        (
            "claude-code".into(),
            project.join(".claude/settings.local.json"),
        ),
        ("codex-cli".into(), project.join(".codex/config.toml")),
        ("codex-cli".into(), project.join(".codex/.ember.toml")),
        ("gemini-cli".into(), expand_tilde("~/.gemini/config.toml")),
        ("opencode".into(), project.join(".opencode/config.json")),
    ];
    for entry in manifest::load_all_manifests() {
        if let Some(cfg) = entry.config {
            let path = cfg.target(&project);
            if !targets.iter().any(|(_, target)| target == &path) {
                targets.push((entry.agent.name, path));
            }
        }
    }
    targets
}

fn ownership_path(target: &Path) -> PathBuf {
    rollback::sibling(target, ".ember-managed")
}

fn restore_or_clean(target: &Path, agent_name: &str) -> Result<ConfigReport> {
    let ownership = ownership_path(target);
    let backup = backup_path_for(target);
    let backup = backup.exists().then_some(backup);
    let (action, reason) = if let Some(change) = Change::load(&ownership)? {
        let current = rollback::read_optional(target)?;
        let restored = change
            .revert(current.clone())
            .with_context(|| format!("reconciling changes in {}", target.display()))?;
        if restored != current {
            if let Some(content) = &restored {
                rollback::atomic_write(target, content.as_bytes())?;
            } else {
                std::fs::remove_file(target)?;
            }
        }
        if let Some(backup) = &backup {
            std::fs::remove_file(backup)?;
        }
        std::fs::remove_file(&ownership)?;
        if restored.is_none() && current.is_some() {
            ("removed", "removed unedited Ember-created config")
        } else {
            ("restored", "reverted tracked Ember settings")
        }
    } else if backup.is_some() {
        (
            "skipped",
            "legacy backup has no ownership record; review the backup manually",
        )
    } else {
        ("none", "no tracked Ember settings")
    };
    Ok(ConfigReport {
        agent: agent_name.to_string(),
        path: Some(target.to_path_buf()),
        action: action.to_string(),
        backup,
        reason: reason.to_string(),
        preview: None,
    })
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

pub(super) fn write_with_backup(
    agent_name: &str,
    target: &Path,
    content: &str,
    dry_run: bool,
    format: Format,
) -> Result<ConfigReport> {
    let current = rollback::read_optional(target)?;
    let existed = current.is_some();
    let backup = backup_path_for(target);
    let bak = (existed || backup.exists()).then_some(backup);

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

    let ownership = ownership_path(target);
    let previous = rollback::read_optional(&ownership)?;
    let mut new_backup = None;
    let before = if let Some(change) = Change::load(&ownership)? {
        change.revert(current.clone())?
    } else {
        if let Some(bak_path) = &bak {
            if bak_path.exists() {
                bail!(
                    "review legacy Ember backup {} before reconfiguring {}",
                    bak_path.display(),
                    target.display()
                );
            }
            new_backup = current.as_ref().map(|original| (bak_path, original));
        }
        current.clone()
    };

    Change::save(&ownership, format, before, content.to_owned())?;
    let write = (|| {
        if let Some((path, original)) = new_backup {
            rollback::atomic_write(path, original.as_bytes())?;
        }
        rollback::atomic_write(target, content.as_bytes())
    })();
    if let Err(error) = write {
        if let Some(previous) = previous {
            rollback::atomic_write(&ownership, previous.as_bytes())?;
        } else {
            if let Some((backup, _)) = new_backup {
                if backup.exists() {
                    std::fs::remove_file(backup)?;
                }
            }
            std::fs::remove_file(&ownership)?;
        }
        return Err(error);
    }
    Ok(ConfigReport {
        agent: agent_name.to_string(),
        path: Some(target.to_path_buf()),
        action: if existed { "updated" } else { "created" }.to_string(),
        backup: bak.filter(|path| path.exists()),
        reason: "configured".to_string(),
        preview: None,
    })
}
