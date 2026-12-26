use crate::agents::{configure, detect};
use anyhow::Result;
use std::path::Path;

pub fn list(project: &Path) -> Result<()> {
    let agents = detect::detect_all(project);
    println!(
        "{:<14} {:<10} {:<16} {:<12} Path",
        "Agent", "Detected", "Auto-Config", "Configured"
    );
    for a in agents {
        let path_str = a
            .config_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".into());
        println!(
            "{:<14} {:<10} {:<16} {:<12} {}",
            a.name,
            if a.detected { "yes" } else { "no" },
            if a.auto_configurable { "yes" } else { "manual" },
            if a.already_configured { "yes" } else { "no" },
            path_str
        );
    }
    Ok(())
}

pub fn enable(name: &str, project: &Path) -> Result<()> {
    let r = configure::configure_agent(name, project, "http://127.0.0.1:8080", false)?;
    match r.path {
        Some(p) => println!("✓ {} {}: {}", r.action, r.agent, p.display()),
        None => println!("{}", r.reason),
    }
    Ok(())
}

pub fn disable(name: &str, project: &Path) -> Result<()> {
    let r = configure::disable_agent(name, project)?;
    match r.path {
        Some(p) => println!("✓ {} {}: {}", r.action, r.agent, p.display()),
        None => println!("{}", r.reason),
    }
    Ok(())
}
