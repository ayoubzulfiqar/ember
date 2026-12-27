use crate::agents::{configure, detect, manifest};
use crate::util::canonicalize_project_path;
use anyhow::Result;
use std::io::{self, Write};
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
    // Prefer manifest if a user manifest exists in ~/.ember/agents.d/<name>.toml
    let user_manifest_path = manifest::user_manifests_dir().join(format!("{name}.toml"));
    if user_manifest_path.exists() {
        let m = manifest::load_manifest_file(&user_manifest_path)?;
        let r = manifest::apply_manifest(&m, project, "http://127.0.0.1:8080", "default", false)?;
        match r.path {
            Some(p) => println!("✓ {} {}: {}", r.action, r.agent, p.display()),
            None => println!("{}", r.reason),
        }
        return Ok(());
    }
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
        Some(p) => println!("{} {} at {} ({})", r.action, r.agent, p.display(), r.reason),
        None => println!("{}", r.reason),
    }
    Ok(())
}

pub fn discover() -> Result<()> {
    let found = manifest::discover_system_agents();
    println!("Scanning for LLM agents...\n");

    for (label, cat, icon) in [
        (
            "Standard agents (supported, auto-configurable)",
            "standard",
            "✓",
        ),
        (
            "Non-standard agents (manifest required)",
            "unregistered",
            "?",
        ),
        ("Env-var-only agents (use ember wrap)", "wrap", "·"),
    ] {
        let items: Vec<_> = found.iter().filter(|a| a.category == cat).collect();
        if items.is_empty() {
            continue;
        }
        println!("{label}:");
        for a in items {
            println!("  {icon} {:<18} {:<30} ({})", a.name, a.location, a.note);
        }
        println!();
    }

    println!("To configure:");
    println!("  ember init                 — auto-configures standard agents");
    println!("  ember agent register       — for non-standard agents");
    println!("  ember wrap <agent> [args]  — universal fallback for any agent");
    Ok(())
}

pub fn register(name: Option<&str>, from_template: Option<&str>, project: &Path) -> Result<()> {
    let abs_project = canonicalize_project_path(project);
    let agent_name = match name {
        Some(n) => n.to_string(),
        None => {
            print!("Agent name: ");
            io::stdout().flush()?;
            let mut s = String::new();
            io::stdin().read_line(&mut s)?;
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                anyhow::bail!("agent name cannot be empty");
            }
            trimmed
        }
    };

    let (template, cfg_path, base_url_key) = if let Some(t) = from_template {
        let default_path = if t == "custom-toml" {
            format!(".{agent_name}/config.toml")
        } else {
            format!(".{agent_name}/config.json")
        };
        (t.to_string(), default_path, "api.base_url".to_string())
    } else {
        print!("Template [openai-compatible/anthropic-compatible/custom-json/custom-toml] (custom-json): ");
        io::stdout().flush()?;
        let mut t = String::new();
        io::stdin().read_line(&mut t)?;
        let tmpl = if t.trim().is_empty() {
            "custom-json".to_string()
        } else {
            t.trim().to_string()
        };
        let default_path = if tmpl == "custom-toml" {
            format!(".{agent_name}/config.toml")
        } else {
            format!(".{agent_name}/config.json")
        };
        print!("Config file [{default_path}]: ");
        io::stdout().flush()?;
        let mut p = String::new();
        io::stdin().read_line(&mut p)?;
        let path = if p.trim().is_empty() {
            default_path
        } else {
            p.trim().to_string()
        };
        print!("Config key for base URL [api.base_url]: ");
        io::stdout().flush()?;
        let mut k = String::new();
        io::stdin().read_line(&mut k)?;
        let key = if k.trim().is_empty() {
            "api.base_url".to_string()
        } else {
            k.trim().to_string()
        };
        (tmpl, path, key)
    };

    let toml_text =
        manifest::manifest_from_template(&agent_name, &template, &cfg_path, &base_url_key)?;
    let dir = manifest::user_manifests_dir();
    std::fs::create_dir_all(&dir)?;
    let out_path = dir.join(format!("{agent_name}.toml"));
    std::fs::write(&out_path, &toml_text)?;
    println!("Created manifest: {}", out_path.display());

    let parsed: manifest::AgentManifest = toml::from_str(&toml_text)?;
    if parsed.config.is_some() {
        let rep = manifest::apply_manifest(
            &parsed,
            &abs_project,
            "http://127.0.0.1:8080",
            "default",
            false,
        )?;
        if let Some(p) = rep.path {
            println!("Applied config ({}): {}", rep.action, p.display());
            if let Some(bak) = rep.backup {
                println!("  backup: {}", bak.display());
            }
        }
    } else {
        println!("Run with: ember wrap {agent_name}");
    }
    Ok(())
}
