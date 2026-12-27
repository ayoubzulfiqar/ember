use crate::agents::{configure, detect};
use crate::config::Config;
use crate::session::store::SqliteStore;
use crate::util::{canonicalize_project_path, default_config_path, now_unix_ms, pid_file_path};
use anyhow::Result;
use serde::Serialize;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub section: String,
    pub status: CheckStatus,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub checks: Vec<CheckResult>,
    pub has_failures: bool,
}

/// Evaluate agent configuration completeness from file contents.
pub fn check_agent_config(agent_name: &str, path: &Path) -> CheckResult {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => {
            return CheckResult {
                section: "agents".into(),
                status: CheckStatus::Warn,
                message: format!("{agent_name} config unreadable ({})", path.display()),
                hint: Some(format!("run: ember agents enable {agent_name}")),
            };
        }
    };

    match agent_name {
        "claude-code" => {
            let has_base = content.contains("ANTHROPIC_BASE_URL");
            let has_hdrs = content.contains("X-Ember-Project") && content.contains("X-Ember-Agent");
            if has_base && has_hdrs {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Ok,
                    message: format!("claude-code configured ({})", path.display()),
                    hint: if content.contains("X-Ember-Session") {
                        None
                    } else {
                        Some("consider adding X-Ember-Session for stable tracking".into())
                    },
                }
            } else {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Warn,
                    message: format!(
                        "claude-code config missing ember base_url or headers ({})",
                        path.display()
                    ),
                    hint: Some("run: ember agents enable claude-code".into()),
                }
            }
        }
        "codex-cli" => {
            let has_base = content.contains("base_url");
            let has_hdrs = content.contains("[headers]") && content.contains("X-Ember-Project");
            if has_base && has_hdrs {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Ok,
                    message: format!("codex-cli configured ({})", path.display()),
                    hint: None,
                }
            } else {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Warn,
                    message: format!(
                        "codex-cli configured but no header block in {}",
                        path.display()
                    ),
                    hint: Some("run: ember agents enable codex-cli".into()),
                }
            }
        }
        "gemini-cli" => {
            if content.contains("base_url") {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Ok,
                    message: format!("gemini-cli configured ({})", path.display()),
                    hint: None,
                }
            } else {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Warn,
                    message: format!("gemini-cli missing base_url in {}", path.display()),
                    hint: Some("run: ember agents enable gemini-cli".into()),
                }
            }
        }
        "opencode" => {
            if content.contains("base_url") && content.contains("X-Ember-Agent") {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Ok,
                    message: format!("opencode configured ({})", path.display()),
                    hint: None,
                }
            } else {
                CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Warn,
                    message: format!("opencode missing ember headers in {}", path.display()),
                    hint: Some("run: ember agents enable opencode".into()),
                }
            }
        }
        _ => CheckResult {
            section: "agents".into(),
            status: CheckStatus::Warn,
            message: format!("{agent_name} requires manual setup"),
            hint: Some("see README.md#manual-setup".into()),
        },
    }
}

pub async fn run(
    project: &Path,
    config_path: Option<&Path>,
    json_output: bool,
    fix: bool,
    costs: bool,
) -> Result<()> {
    let abs_project = canonicalize_project_path(project);
    let cfg_path = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let cfg = Config::load(Some(&cfg_path))?;

    let mut checks = Vec::new();

    // 1. Daemon check
    let health_url = format!("http://{}/_ember/health", cfg.server.bind);
    let daemon_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    let pid = std::fs::read_to_string(pid_file_path())
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    match super::admin_request(daemon_client.get(&health_url), &cfg.server)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => {
            let v: serde_json::Value = r.json().await.unwrap_or_default();
            let up_ms = v.get("uptime_ms").and_then(|x| x.as_u64()).unwrap_or(0);
            checks.push(CheckResult {
                section: "daemon".into(),
                status: CheckStatus::Ok,
                message: format!(
                    "running on {} (uptime {}, PID {})",
                    cfg.server.bind,
                    fmt_uptime(up_ms),
                    pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into())
                ),
                hint: None,
            });
        }
        _ => checks.push(CheckResult {
            section: "daemon".into(),
            status: CheckStatus::Fail,
            message: format!("not reachable on {}", cfg.server.bind),
            hint: Some("run: ember serve".into()),
        }),
    }

    checks.push(CheckResult {
        section: "daemon".into(),
        status: CheckStatus::Ok,
        message: if cfg_path.exists() {
            format!("config loaded from {}", cfg_path.display())
        } else {
            format!(
                "using compiled defaults ({} not created yet)",
                cfg_path.display()
            )
        },
        hint: None,
    });

    // 2. Provider reachability checks (HEAD with 5s timeout)
    let prov_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()?;
    for (_name, url) in [
        ("anthropic", &cfg.providers.anthropic.base_url),
        ("gemini", &cfg.providers.gemini.base_url),
        ("openai", &cfg.providers.openai.base_url),
    ] {
        let host = url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap_or(url.as_str());
        let t0 = Instant::now();
        match prov_client.head(url).send().await {
            Ok(resp) => {
                let ms = t0.elapsed().as_millis();
                let status = if resp.status().is_server_error() {
                    CheckStatus::Fail
                } else if resp.status().is_client_error() {
                    CheckStatus::Warn
                } else {
                    CheckStatus::Ok
                };
                checks.push(CheckResult {
                    section: "providers".into(),
                    status,
                    message: format!("{host} reachable ({ms}ms, HTTP {})", resp.status().as_u16()),
                    hint: if status == CheckStatus::Warn {
                        Some("HTTP 4xx on HEAD is normal for auth-protected API roots".into())
                    } else {
                        None
                    },
                });
            }
            Err(e) => checks.push(CheckResult {
                section: "providers".into(),
                status: CheckStatus::Fail,
                message: format!("{host} unreachable ({e})"),
                hint: Some("check network/DNS or provider base_url in config".into()),
            }),
        }
    }

    // 3. Agent checks
    let detected = detect::detect_all(&abs_project);
    for a in &detected {
        if !a.detected {
            continue;
        }
        if !a.auto_configurable {
            checks.push(CheckResult {
                section: "agents".into(),
                status: CheckStatus::Warn,
                message: format!("{} — not auto-configurable", a.name),
                hint: Some(format!("see README.md (manual setup for {})", a.name)),
            });
            continue;
        }
        if let Some(path) = &a.config_path {
            let res = check_agent_config(a.name, path);
            if fix && res.status != CheckStatus::Ok {
                let _ = configure::configure_agent(
                    a.name,
                    &abs_project,
                    &format!("http://{}", cfg.server.bind),
                    false,
                );
                checks.push(CheckResult {
                    section: "agents".into(),
                    status: CheckStatus::Ok,
                    message: format!("{} auto-fixed ({})", a.name, path.display()),
                    hint: None,
                });
            } else {
                checks.push(res);
            }
        } else {
            checks.push(CheckResult {
                section: "agents".into(),
                status: CheckStatus::Warn,
                message: format!("{} detected but not configured", a.name),
                hint: Some(format!("run: ember agents enable {}", a.name)),
            });
        }
    }

    // 4. Traffic summary (last hour)
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let since_1h = now_unix_ms().saturating_sub(3600 * 1000);
    let summary = store.query_traffic_summary(since_1h)?;

    let has_failures = checks.iter().any(|c| c.status == CheckStatus::Fail);

    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "checks": checks,
                "traffic_1h": summary,
                "has_failures": has_failures,
            }))?
        );
    } else {
        for (label, section) in [
            ("Daemon", "daemon"),
            ("Providers", "providers"),
            ("Agents", "agents"),
        ] {
            println!("{label}:");
            for c in checks.iter().filter(|c| c.section == section) {
                let icon = match c.status {
                    CheckStatus::Ok => "✓",
                    CheckStatus::Warn => "⚠",
                    CheckStatus::Fail => "✗",
                };
                println!("  {icon} {}", c.message);
                if let Some(hint) = &c.hint {
                    println!("    → {hint}");
                }
            }
            println!();
        }
        println!("Recent traffic (last hour):");
        let agents_str = if summary.by_agent.is_empty() {
            "none".to_string()
        } else {
            summary
                .by_agent
                .iter()
                .map(|(a, n)| format!("{n} {a}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        println!("  Sessions: {} ({agents_str})", summary.sessions);
        println!("  Turns: {}", summary.turns);
        println!(
            "  Cost: ${:.2} (cold-miss: ${:.2}, {:.0}%)",
            summary.total_usd, summary.cold_miss_usd, summary.cold_miss_pct
        );
        if summary.fragile_derivation_turns > 0 {
            println!(
                "  Warnings: {} turns with session_derived_from=body (fragile path)",
                summary.fragile_derivation_turns
            );
        }

        if costs {
            println!("\nCost accuracy (last 24h):");
            let since_24h = now_unix_ms().saturating_sub(24 * 3600 * 1000);
            let totals = store.query_provider_totals(since_24h, None)?;
            for (prov, console_url) in [
                ("anthropic", "https://console.anthropic.com/usage"),
                ("gemini", "https://aistudio.google.com/usage"),
                ("openai", "https://platform.openai.com/usage"),
            ] {
                let row = totals.iter().find(|t| t.provider == prov);
                let total_usd = row.map(|r| r.total_usd).unwrap_or(0.0);
                println!("  {prov}:");
                if total_usd == 0.0 && row.is_none() {
                    println!("    Ember total: $0.00 (no traffic)");
                } else {
                    println!("    Ember total: ${total_usd:.2}");
                    println!("    Verify against: {console_url}");
                    println!("    → ember validation run cost-cross-check --provider {prov}");
                }
                if let Some(ts) = crate::cli::validation::latest_cross_check_ts(prov) {
                    let age = now_unix_ms().saturating_sub(ts).max(0) as u64;
                    println!("    Last verified: {} ago", fmt_uptime(age));
                }
            }
        }
    }

    if has_failures {
        std::process::exit(1);
    }
    Ok(())
}

pub fn fmt_uptime(uptime_ms: u64) -> String {
    let total_secs = uptime_ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m {secs}s")
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_check_agent_config_claude_and_codex() {
        let dir = tempfile::tempdir().unwrap();
        let claude_ok = dir.path().join("settings.local.json");
        std::fs::write(
            &claude_ok,
            r#"{"env":{"ANTHROPIC_BASE_URL":"http://127.0.0.1:8080","ANTHROPIC_CUSTOM_HEADERS":"X-Ember-Project: /p\nX-Ember-Agent: claude-code\nX-Ember-Session: s1"}}"#,
        )
        .unwrap();
        assert_eq!(
            check_agent_config("claude-code", &claude_ok).status,
            CheckStatus::Ok
        );

        let codex_warn = dir.path().join("config.toml");
        std::fs::write(&codex_warn, "base_url = \"http://127.0.0.1:8080\"\n").unwrap();
        assert_eq!(
            check_agent_config("codex-cli", &codex_warn).status,
            CheckStatus::Warn
        );
    }
}
