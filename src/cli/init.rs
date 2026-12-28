use crate::agents::{configure, detect};
use crate::providers::detect as provider_detect;
use crate::providers::manifest::load_all_manifests;
use crate::util::{canonicalize_project_path, default_config_path};
use anyhow::Result;
use std::io::{self, Write};
use std::path::Path;

const EXAMPLE_CONFIG: &str = include_str!("../../config.example.toml");

#[derive(Debug, Default)]
pub struct InitOptions {
    pub yes: bool,
    pub dry_run: bool,
    pub no_agents: bool,
    pub no_providers: bool,
    pub probe_only: bool,
}

pub async fn run(project: &Path, opts: InitOptions) -> Result<()> {
    let abs_project = canonicalize_project_path(project);
    let project_name = abs_project
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "project".to_string());

    println!("Setting up ember for {}\n", abs_project.display());

    // Step 1: Detecting agents
    let detected = if opts.no_agents {
        Vec::new()
    } else {
        println!("Step 1: Detecting agents...");
        let d = detect::detect_all(&abs_project);
        for a in &d {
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
            println!("  {icon} {}{status}", a.name);
        }
        d
    };

    // Step 2: Detecting providers
    let mut configured_providers_count = 0usize;
    let global_path = default_config_path();
    if !opts.no_providers {
        println!("\nStep 2: Detecting providers...");
        let manifests = load_all_manifests(Some(&abs_project))?;
        let report = provider_detect::discover_all(
            &manifests,
            !opts.probe_only,
            true,
            !opts.probe_only,
            None,
        )
        .await;
        crate::cli::providers::print_discovery_report(&report);

        let existing = crate::config::Config::load(Some(&global_path)).unwrap_or_default();
        let new_props: Vec<_> = report
            .proposals
            .iter()
            .filter(|p| existing.providers.get(&p.name).is_none())
            .cloned()
            .collect();

        if !new_props.is_empty() {
            let approve = if opts.dry_run {
                false
            } else if opts.yes {
                true
            } else {
                print!(
                    "Add these {} provider(s) to {}? [Y/n]: ",
                    new_props.len(),
                    global_path.display()
                );
                io::stdout().flush()?;
                let mut ans = String::new();
                io::stdin().read_line(&mut ans)?;
                let a = ans.trim().to_ascii_lowercase();
                a.is_empty() || a == "y" || a == "yes"
            };
            if opts.dry_run {
                println!(
                    "[dry-run] Would add {} provider(s) to {}",
                    new_props.len(),
                    global_path.display()
                );
            } else if approve {
                if !global_path.exists() {
                    if let Some(parent) = global_path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&global_path, EXAMPLE_CONFIG)?;
                }
                let (added, _) =
                    crate::cli::providers::write_providers_to_config(&global_path, &new_props)?;
                configured_providers_count = added;
                println!("  ✓ Added {added} provider(s) to {}", global_path.display());
            }
        } else {
            println!("  (no new providers detected)");
        }
    }

    // Step 3: Project + global config
    let proj_cfg_dir = abs_project.join(".ember");
    let proj_cfg_path = proj_cfg_dir.join("config.toml");
    let proj_cfg_content = format!("[project]\nname = \"{project_name}\"\n");

    if opts.dry_run {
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
        if !global_path.exists() {
            if let Some(parent) = global_path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&global_path, EXAMPLE_CONFIG)?;
        }
    }

    // Step 4: Configuring agents
    let mut configured_agents: Vec<String> = Vec::new();
    let should_configure_agents = if opts.no_agents {
        false
    } else if opts.yes || opts.dry_run {
        true
    } else {
        print!("Configure detected agents? [Y/n] ");
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        let ans = input.trim().to_ascii_lowercase();
        ans.is_empty() || ans == "y" || ans == "yes"
    };

    if should_configure_agents {
        println!("\nStep 3: Configuring agents...");
        for a in &detected {
            if a.detected && a.auto_configurable && !a.already_configured {
                let report = configure::configure_agent(
                    a.name,
                    &abs_project,
                    "http://127.0.0.1:8080",
                    opts.dry_run,
                )?;
                if opts.dry_run {
                    if let (Some(p), Some(preview)) = (&report.path, &report.preview) {
                        println!("\n[dry-run] Would write {}:\n{preview}", p.display());
                    }
                } else if let Some(p) = &report.path {
                    configured_agents.push(report.agent.clone());
                    println!("  ✓ {} ({}): {}", report.agent, report.action, p.display());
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
                                    opts.dry_run,
                                ) {
                                    if let Some(rp) = &rep.path {
                                        configured_agents.push(rep.agent.clone());
                                        println!(
                                            "  ✓ {} ({}): {}",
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

    if !opts.dry_run {
        println!("\n✓ Ember initialized.");
        println!("  1. Start the daemon:  ember serve");
        println!("  2. Test routing:      ember agents discover");
        println!("  3. Verify setup:      ember doctor");
        println!("  Configured providers added: {configured_providers_count}");
        println!(
            "  Configured agents:          {} ({})",
            configured_agents.len(),
            if configured_agents.is_empty() {
                "none".into()
            } else {
                configured_agents.join(", ")
            }
        );
    }
    Ok(())
}
