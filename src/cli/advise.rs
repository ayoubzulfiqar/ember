use crate::advisor;
use crate::config::{layers, Config};
use crate::session::key::project_hash;
use crate::session::store::SqliteStore;
use crate::util::{canonicalize_project_path, default_config_path, ember_home, now_unix_ms};
use anyhow::Result;
use std::io::{self, Write};
use std::path::Path;

pub fn run(project: &Path, apply_high: bool, json_out: bool) -> Result<()> {
    let abs = canonicalize_project_path(project);
    let hash = project_hash(&abs.to_string_lossy());
    let cfg = layers::resolve_config_from_paths(
        &ember_home(),
        &default_config_path(),
        &abs,
        "default",
        "",
    )
    .unwrap_or_else(|_| Config::default());
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let suggestions = advisor::generate_suggestions(&store, &cfg, &hash, now_unix_ms())?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&suggestions)?);
        return Ok(());
    }

    if suggestions.is_empty() {
        println!("✓ No actionable suggestions for {}.", abs.display());
        return Ok(());
    }

    println!(
        "Advisor suggestions for {} (project: {hash}):\n",
        abs.display()
    );
    for (idx, s) in suggestions.iter().enumerate() {
        println!(
            "{}. [{}] {} (~${:.2}/mo)",
            idx + 1,
            s.severity,
            s.title,
            s.impact_usd_monthly
        );
        println!("   Why:  {}", s.why);
        println!("   Run:  {}", s.command);
        println!("   Docs: {}\n", s.docs_link);
    }

    if apply_high {
        let high: Vec<_> = suggestions
            .iter()
            .filter(|s| s.severity == "HIGH")
            .collect();
        for s in high {
            if let Some(rest) = s.command.strip_prefix("ember ttl set ") {
                let mut parts = rest.split_whitespace();
                if let (Some(model), Some(dur)) = (parts.next(), parts.next()) {
                    print!("Apply '{}' ({model} -> {dur})? [y/N] ", s.title);
                    io::stdout().flush()?;
                    let mut line = String::new();
                    io::stdin().read_line(&mut line)?;
                    if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                        crate::cli::ttl::set(model, dur, &abs)?;
                    }
                }
            }
        }
    }
    Ok(())
}
