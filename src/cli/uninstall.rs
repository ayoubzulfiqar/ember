use crate::agents::configure;
use crate::util::canonicalize_project_path;
use anyhow::Result;
use std::io::{self, Write};
use std::path::Path;

pub fn run(project: &Path, yes: bool) -> Result<()> {
    let abs_project = canonicalize_project_path(project);
    if !yes {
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

    println!(
        "✓ Ember uninstalled cleanly from {}.",
        abs_project.display()
    );
    Ok(())
}
