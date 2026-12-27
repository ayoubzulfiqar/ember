use super::manifest;
use super::rollback::{self, Change, Format};
use crate::agents::specs::find_spec;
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
        let (action, reason) = match agent_name {
            "codex-cli" => (
                "wrap",
                "Use ember wrap codex; Codex requires provider settings at user or command scope"
                    .to_string(),
            ),
            "gemini-cli" => (
                "wrap",
                "Use ember wrap gemini with Gemini API-key authentication".to_string(),
            ),
            _ => (
                "manual",
                format!("Agent '{agent_name}' requires manual setup (see README)."),
            ),
        };
        return Ok(ConfigReport {
            agent: agent_name.to_string(),
            path: None,
            action: action.to_string(),
            backup: None,
            reason,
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
            let mut headers: Vec<_> = env_obj
                .get("ANTHROPIC_CUSTOM_HEADERS")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .lines()
                .filter(|line| {
                    !line.split_once(':').is_some_and(|(name, value)| {
                        name.trim().eq_ignore_ascii_case("x-ember-project")
                            || name.trim().eq_ignore_ascii_case("x-ember-agent")
                            || (name.trim().eq_ignore_ascii_case("x-ember-session")
                                && value.trim() == "${CLAUDE_SESSION_ID}")
                    })
                })
                .map(str::to_owned)
                .collect();
            headers.push(format!("X-Ember-Project: {abs_str}"));
            headers.push("X-Ember-Agent: claude-code".into());
            env_obj.insert(
                "ANTHROPIC_CUSTOM_HEADERS".into(),
                json!(headers.join(
                    "
"
                )),
            );
            let rendered = serde_json::to_string_pretty(&root)?;
            write_with_backup(agent_name, &target, &rendered, dry_run, Format::Json)
        }
        "opencode" => {
            let target = abs_project.join("opencode.json");
            if abs_project.join("opencode.jsonc").exists() {
                return Ok(ConfigReport {
                    agent: agent_name.to_string(),
                    path: None,
                    action: "manual".into(),
                    backup: None,
                    reason: "Configure the existing opencode.jsonc using the provider settings in docs/manual-setup.md".into(),
                    preview: None,
                });
            }
            let mut root = read_json_or_empty(&target)?;
            let provider = root
                .get("model")
                .and_then(Value::as_str)
                .and_then(|model| model.split_once('/'))
                .map_or("openai", |(provider, _)| provider)
                .to_owned();
            let config = root
                .as_object_mut()
                .context("OpenCode config must be an object")?;
            let (providers_key, settings_key) =
                if config.contains_key("provider") && !config.contains_key("providers") {
                    ("provider", "options")
                } else {
                    ("providers", "settings")
                };
            let providers = object_entry(config, providers_key)?;
            let upstream = object_entry(providers, &provider)?;
            let settings = object_entry(upstream, settings_key)?;
            let base = proxy_url.trim_end_matches('/');
            let base = if provider == "google" {
                format!("{base}/v1beta")
            } else {
                format!("{base}/v1")
            };
            settings.insert("baseURL".into(), json!(base));
            let headers = if settings_key == "options" {
                object_entry(settings, "headers")?
            } else {
                object_entry(upstream, "headers")?
            };
            headers.insert("X-Ember-Project".into(), json!(abs_str));
            headers.insert("X-Ember-Agent".into(), json!("opencode"));
            let rendered = serde_json::to_string_pretty(&root)?;
            write_with_backup(agent_name, &target, &rendered, dry_run, Format::Json)
        }
        _ => bail!("agent '{agent_name}' has no auto-config writer"),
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
        ("opencode".into(), project.join("opencode.json")),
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

fn object_entry<'a>(
    object: &'a mut serde_json::Map<String, Value>,
    name: &str,
) -> Result<&'a mut serde_json::Map<String, Value>> {
    object
        .entry(name)
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .with_context(|| format!("OpenCode config '{name}' must be an object"))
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
