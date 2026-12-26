use crate::agents::{configure, detect};
use crate::util::{canonicalize_project_path, default_config_path};
use anyhow::Result;
use std::io::{self, Write};
use std::path::Path;

const EXAMPLE_CONFIG: &str = include_str!("../../config.example.toml");

pub fn run(project: &Path, yes: bool, dry_run: bool, no_agents: bool) -> Result<()> {
    let abs_project = canonicalize_project_path(project);
    let project_name = abs_project
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".to_string());

    let detected = detect::detect_all(&abs_project);
    println!("Detected agents:");
    for a in &detected {
        if !a.detected {
            continue;
        }
        let icon = if a.auto_configurable { "✓" } else { "✗" };
        let status = if a.already_configured {
            " (already configured)"
        } else if a.auto_configurable {
            " (auto-configurable)"
        } else {
            " (manual setup)"
        };
        println!("  {icon} {}{}", a.name, status);
    }

    let should_configure_agents = if no_agents {
        false
    } else if yes || dry_run {
        true
    } else {
        print!("Configure detected agents? [Y/n] ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        let ans = input.trim().to_ascii_lowercase();
        ans.is_empty() || ans == "y" || ans == "yes"
    };

    let proj_cfg_dir = abs_project.join(".ember");
    let proj_cfg_path = proj_cfg_dir.join("config.toml");
    let proj_cfg_content = format!("[project]\nname = \"{project_name}\"\n");

    if dry_run {
        println!(
            "\n[dry-run] Would write {}:\n{}",
            proj_cfg_path.display(),
            proj_cfg_content
        );
    } else {
        std::fs::create_dir_all(&proj_cfg_dir)?;
        if !proj_cfg_path.exists() {
            std::fs::write(&proj_cfg_path, proj_cfg_content)?;
        }
        let global_path = default_config_path();
        if !global_path.exists() {
            if let Some(parent) = global_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&global_path, EXAMPLE_CONFIG)?;
        }
    }

    if should_configure_agents {
        for a in &detected {
            if a.detected && a.auto_configurable {
                let report = configure::configure_agent(
                    a.name,
                    &abs_project,
                    "http://127.0.0.1:8080",
                    dry_run,
                )?;
                if dry_run {
                    if let (Some(p), Some(preview)) = (&report.path, &report.preview) {
                        println!("\n[dry-run] Would write {}:\n{preview}", p.display());
                    }
                } else if let Some(p) = &report.path {
                    println!("  → {} ({}): {}", report.agent, report.action, p.display());
                    if let Some(bak) = &report.backup {
                        println!("    backup: {}", bak.display());
                    }
                    if report.agent == "gemini-cli" {
                        println!("    {}", report.reason);
                    }
                }
            }
        }
        // Apply any user-registered manifests in ~/.ember/agents.d/*.toml
        let udir = crate::agents::manifest::user_manifests_dir();
        if udir.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&udir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("toml") {
                        if let Ok(m) = crate::agents::manifest::load_manifest_file(&p) {
                            if m.config.is_some() {
                                if let Ok(rep) = crate::agents::manifest::apply_manifest(
                                    &m,
                                    &abs_project,
                                    "http://127.0.0.1:8080",
                                    "default",
                                    dry_run,
                                ) {
                                    if let Some(rp) = &rep.path {
                                        println!(
                                            "  → {} ({}): {}",
                                            rep.agent,
                                            rep.action,
                                            rp.display()
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if !dry_run {
        println!("\n✓ Ember initialized.\n");
        println!("1. Start the daemon:  ember serve");
        println!("2. In your next Claude Code session:  ember sessions list");
        println!("\nFor Cursor / Windsurf: manual setup — see README.");
    }
    Ok(())
}
