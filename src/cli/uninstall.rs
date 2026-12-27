use crate::agents::configure;
use crate::util::{canonicalize_project_path, pid_file_path};
use anyhow::Result;
use std::io::{self, Write};
use std::path::Path;

pub fn run(project: &Path, yes: bool, verify: bool) -> Result<()> {
    let abs_project = canonicalize_project_path(project);

    if verify {
        println!("Would:");
        for (_, target) in configure::pending_rollbacks(&abs_project) {
            println!("  Check for tracked Ember settings in {}", target.display());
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
            println!(
                "  {} {} at {} ({})",
                r.action,
                r.agent,
                p.display(),
                r.reason
            );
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
