use crate::agents::configure;
use crate::util::{canonicalize_project_path, expand_tilde, pid_file_path};
use anyhow::Result;
use std::io::{self, Write};
use std::path::Path;

pub fn run(project: &Path, yes: bool, verify: bool) -> Result<()> {
    let abs_project = canonicalize_project_path(project);

    if verify {
        println!("Would:");
        for agent in ["claude-code", "codex-cli", "opencode", "gemini-cli"] {
            let target = match agent {
                "claude-code" => abs_project.join(".claude").join("settings.local.json"),
                "codex-cli" => abs_project.join(".codex").join("config.toml"),
                "opencode" => abs_project.join(".opencode").join("config.json"),
                "gemini-cli" => expand_tilde("~/.gemini/config.toml"),
                _ => continue,
            };
            let bak = configure::backup_path_for(&target);
            if bak.exists() {
                println!("  Restore {} from {}", target.display(), bak.display());
            } else if target.exists() {
                if let Ok(content) = std::fs::read_to_string(&target) {
                    if content.contains("managed by ember") || content.contains("X-Ember-Agent") {
                        println!("  Remove {}", target.display());
                    }
                }
            }
        }
        let ember_dir = abs_project.join(".ember");
        if ember_dir.exists() {
            println!("  Remove {}/", ember_dir.display());
        }
        let pid_path = pid_file_path();
        if let Ok(pid_str) = std::fs::read_to_string(&pid_path) {
            let pid = pid_str.trim();
            if !pid.is_empty() {
                println!("  Stop daemon (PID {pid})");
            }
        }
        if !yes {
            print!("Proceed? [y/N]: ");
            io::stdout().flush()?;
            let mut input = String::new();
            io::stdin().read_line(&mut input)?;
            let ans = input.trim().to_ascii_lowercase();
            if ans != "y" && ans != "yes" {
                println!("Aborted.");
                return Ok(());
            }
        }
    } else if !yes {
        print!(
            "Restore agent backups and remove {}/.ember? [y/N] ",
            abs_project.display()
        );
        io::stdout().flush()?;
        let mut input = String::new();
        io::stdin().read_line(&mut input)?;
        let ans = input.trim().to_ascii_lowercase();
        if ans != "y" && ans != "yes" {
            println!("Aborted.");
            return Ok(());
        }
    }

    let reports = configure::restore_all_backups(&abs_project)?;
    for r in reports {
        if let Some(p) = r.path {
            println!("  {} {}: {}", r.action, r.agent, p.display());
        }
    }

    let ember_dir = abs_project.join(".ember");
    if ember_dir.exists() {
        std::fs::remove_dir_all(&ember_dir)?;
        println!("  removed {}", ember_dir.display());
    }

    if verify && pid_file_path().exists() {
        let _ = crate::cli::serve::run_stop();
    }

    println!(
        "✓ Ember uninstalled cleanly from {}.",
        abs_project.display()
    );
    Ok(())
}
