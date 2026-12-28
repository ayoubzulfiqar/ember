use crate::config::Config;
use crate::providers::detect::{self, DiscoveryReport};
use crate::providers::extractors::ProposedProvider;
use crate::providers::manifest::{
    self, load_all_manifests, mask_api_key, render_manifest_template, user_providers_dir,
    ProviderType,
};
use crate::session::store::SqliteStore;
use crate::util::default_config_path;
use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Default)]
pub struct DiscoverOptions {
    pub yes: bool,
    pub auto_add: bool,
    pub probe_url: Option<String>,
    pub no_probe: bool,
    pub no_scrape: bool,
    pub probe_only: bool,
    pub config_path: Option<PathBuf>,
}

pub async fn discover(opts: DiscoverOptions) -> Result<()> {
    let manifests = load_all_manifests(None)?;
    let do_env = !opts.probe_only;
    let do_probe = !opts.no_probe;
    let do_scrape = !opts.no_scrape && !opts.probe_only;

    println!("Scanning for providers...\n");
    let report = detect::discover_all(
        &manifests,
        do_env,
        do_probe,
        do_scrape,
        opts.probe_url.as_deref(),
    )
    .await;

    print_discovery_report(&report);

    let cfg_path = opts.config_path.unwrap_or_else(default_config_path);
    let existing = Config::load(Some(&cfg_path)).unwrap_or_default();
    let new_proposals: Vec<ProposedProvider> = report
        .proposals
        .iter()
        .filter(|p| existing.providers.get(&p.name).is_none())
        .cloned()
        .collect();

    if new_proposals.is_empty() {
        println!("\nNo new providers to add (existing providers are already configured).");
        return Ok(());
    }

    let to_add: Vec<ProposedProvider> = if opts.auto_add {
        new_proposals
            .into_iter()
            .filter(|p| p.confidence >= 0.7)
            .collect()
    } else if opts.yes {
        new_proposals
            .into_iter()
            .filter(|p| p.confidence >= 0.9)
            .collect()
    } else {
        println!("\nProposed additions to {}:", cfg_path.display());
        for p in &new_proposals {
            println!("\n  [providers.{}]", p.name);
            println!("    type = \"{}\"", p.r#type.as_str());
            println!("    base_url = \"{}\"", p.base_url);
            if p.api_key_env.is_empty() {
                println!("    api_key_env = \"\"  (no key needed)");
            } else {
                println!("    api_key_env = \"{}\"", p.api_key_env);
            }
            println!("    source: {}, confidence: {:.1}", p.source, p.confidence);
            for note in &p.notes {
                println!("    notes: {note}");
            }
        }
        print!("\nAdd all {} provider(s)? [y/N/all]: ", new_proposals.len());
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        let ans = line.trim().to_ascii_lowercase();
        if matches!(ans.as_str(), "y" | "yes" | "all") {
            new_proposals
        } else {
            println!("Skipped adding providers.");
            return Ok(());
        }
    };

    if to_add.is_empty() {
        println!("\nNo proposals met the confidence threshold.");
        return Ok(());
    }

    let (added, backup) = write_providers_to_config(&cfg_path, &to_add)?;
    println!("\n✓ Added {added} provider(s) to {}", cfg_path.display());
    if let Some(bak) = backup {
        println!("✓ Backup: {}", bak.display());
    }
    if !report.warnings.is_empty() {
        println!("\nWarnings:");
        for w in &report.warnings {
            println!("  ⚠ {w}");
        }
    }
    println!("\nNext:\n  ember config validate\n  ember agents discover");
    Ok(())
}

pub fn print_discovery_report(report: &DiscoveryReport) {
    if !report.env_hits.is_empty() {
        println!("From environment variables:");
        for h in &report.env_hits {
            let masked = h.masked_key.as_deref().unwrap_or("...");
            println!("  ✓ {:<16} {} ({masked})", h.name, h.api_key_env);
        }
        println!();
    }
    if !report.probe_hits.is_empty() {
        println!("From local endpoints:");
        for h in &report.probe_hits {
            let extra = if h.notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", h.notes.join(", "))
            };
            println!("  ? {:<16} found at {}{extra}", h.name, h.base_url);
        }
        println!();
    }
    if !report.config_hits.is_empty() {
        println!("From other tools' configs:");
        for hit in &report.config_hits {
            let names: Vec<&str> = hit.providers.iter().map(|p| p.name.as_str()).collect();
            println!(
                "  ? {:<16} {}\n                    contains: {}",
                hit.tool,
                hit.path.display(),
                names.join(", ")
            );
        }
    }
}

/// Write proposed providers into `cfg_path` (idempotent, backup on overwrite,
/// NEVER writes API key values — only `api_key_env` names).
pub fn write_providers_to_config(
    cfg_path: &Path,
    proposals: &[ProposedProvider],
) -> Result<(usize, Option<PathBuf>)> {
    if let Some(parent) = cfg_path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let (mut root, backup) = if cfg_path.exists() {
        let raw = std::fs::read_to_string(cfg_path)?;
        let tbl = if raw.trim().is_empty() {
            toml::map::Map::new()
        } else {
            match toml::from_str::<toml::Value>(&raw)? {
                toml::Value::Table(t) => t,
                _ => bail!("config root must be a TOML table"),
            }
        };
        let bak = PathBuf::from(format!("{}.ember-bak", cfg_path.display()));
        std::fs::copy(cfg_path, &bak)?;
        (tbl, Some(bak))
    } else {
        (toml::map::Map::new(), None)
    };

    let providers_tbl = root
        .entry("providers".to_string())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("[providers] must be a TOML table"))?;

    let mut added = 0usize;
    for p in proposals {
        if providers_tbl.contains_key(&p.name) {
            continue;
        }
        let mut entry = toml::map::Map::new();
        entry.insert("type".into(), toml::Value::String(p.r#type.as_str().into()));
        entry.insert("base_url".into(), toml::Value::String(p.base_url.clone()));
        entry.insert(
            "api_key_env".into(),
            toml::Value::String(p.api_key_env.clone()),
        );
        providers_tbl.insert(p.name.clone(), toml::Value::Table(entry));
        added += 1;
    }

    if added > 0 || !cfg_path.exists() {
        std::fs::write(cfg_path, toml::to_string_pretty(&root)?)?;
    }
    Ok((added, backup))
}

pub fn list(config_path: Option<&Path>, json_out: bool) -> Result<()> {
    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let cfg = Config::load(Some(&target))?;
    let manifests = load_all_manifests(None)?;
    let by_name: BTreeMap<String, _> = manifests
        .into_iter()
        .map(|m| (m.provider.name.clone(), m))
        .collect();

    let mut rows = Vec::new();
    let mut ready = 0usize;
    let mut attention = 0usize;

    for (name, ep) in cfg.providers.iter_all() {
        let mf = by_name.get(&name);
        let ptype = ep
            .provider_type
            .clone()
            .or_else(|| mf.map(|m| m.provider.r#type.as_str().to_string()))
            .unwrap_or_else(|| "openai-compatible".into());
        let env_name = ep
            .api_key_env
            .clone()
            .or_else(|| mf.map(|m| m.provider.api_key_env.clone()))
            .unwrap_or_default();
        let requires_key = mf.map_or(!env_name.is_empty(), |m| m.provider.requires_api_key);
        let key_status = if !requires_key || env_name.is_empty() {
            ready += 1;
            "no_key"
        } else if std::env::var(&env_name)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .is_some()
        {
            ready += 1;
            "set"
        } else {
            attention += 1;
            "missing"
        };
        rows.push(serde_json::json!({
            "name": name,
            "type": ptype,
            "base_url": ep.base_url,
            "api_key_env": env_name,
            "key_status": key_status,
        }));
    }

    if json_out {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    println!("Configured providers ({}):\n", rows.len());
    println!(
        "  {:<18} {:<22} {:<40} KEY STATUS",
        "NAME", "TYPE", "BASE URL"
    );
    println!(
        "  {:<18} {:<22} {:<40} ────────────",
        "────────────────", "────────────────────", "──────────────────────────────────────"
    );
    for r in &rows {
        let badge = match r["key_status"].as_str() {
            Some("set") => "✓ set",
            Some("no_key") => "✓ no key",
            _ => "⚠ key not set",
        };
        println!(
            "  {:<18} {:<22} {:<40} {badge}",
            r["name"].as_str().unwrap_or(""),
            r["type"].as_str().unwrap_or(""),
            r["base_url"].as_str().unwrap_or(""),
        );
    }
    println!(
        "\nTotal: {} providers · {ready} ready · {attention} needs attention",
        rows.len()
    );
    Ok(())
}

pub fn register(
    name: Option<&str>,
    from_manifest: Option<&Path>,
    from_template: Option<&str>,
    config_path: Option<&Path>,
) -> Result<()> {
    let dir = user_providers_dir();
    std::fs::create_dir_all(&dir)?;
    let cfg_path = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);

    if let Some(src) = from_manifest {
        let m = manifest::load_manifest_file(src)?;
        let dst = dir.join(format!("{}.toml", m.provider.name));
        std::fs::copy(src, &dst)?;
        let prop = ProposedProvider {
            name: m.provider.name.clone(),
            r#type: m.provider.r#type,
            base_url: m.provider.base_url.clone(),
            api_key_env: m.provider.api_key_env.clone(),
            source: "manifest",
            confidence: 1.0,
            notes: Vec::new(),
            masked_key: None,
            requires_config: m.provider.requires_config,
        };
        let _ = write_providers_to_config(&cfg_path, &[prop])?;
        println!(
            "Provider '{}' registered ({}).",
            m.provider.name,
            dst.display()
        );
        return Ok(());
    }

    let prov_name = match name {
        Some(n) => n.to_string(),
        None => prompt("Provider name: ")?,
    };
    if prov_name.trim().is_empty() {
        bail!("provider name cannot be empty");
    }

    let (ptype, base_url, api_key_env, port) = if let Some(tmpl) = from_template {
        let pt = ProviderType::parse_str(tmpl)?;
        (
            pt,
            "https://api.example.com/v1".to_string(),
            format!(
                "{}_API_KEY",
                prov_name.to_ascii_uppercase().replace('-', "_")
            ),
            None,
        )
    } else {
        let t_raw =
            prompt("Type (openai-compatible / anthropic-compatible / gemini-compatible): ")?;
        let pt = ProviderType::parse_str(&t_raw)?;
        let url = prompt("Base URL: ")?;
        let env_k = prompt("API key env var (blank for none): ")?;
        let local = prompt("Detect on localhost? [y/N]: ")?;
        let port = if matches!(local.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            let p_raw = prompt("Localhost port: ")?;
            p_raw.trim().parse::<u16>().ok()
        } else {
            None
        };
        (pt, url, env_k, port)
    };

    let content = render_manifest_template(&prov_name, ptype, &base_url, &api_key_env, port);
    let dst = dir.join(format!("{prov_name}.toml"));
    std::fs::write(&dst, content)?;
    let prop = ProposedProvider {
        name: prov_name.clone(),
        r#type: ptype,
        base_url,
        api_key_env,
        source: "manifest",
        confidence: 1.0,
        notes: Vec::new(),
        masked_key: None,
        requires_config: false,
    };
    let _ = write_providers_to_config(&cfg_path, &[prop])?;
    println!("Provider '{prov_name}' registered ({}).", dst.display());
    Ok(())
}

pub async fn validate(
    name_filter: Option<&str>,
    reachability: bool,
    config_path: Option<&Path>,
) -> Result<()> {
    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let cfg = Config::load(Some(&target))?;
    let manifests = load_all_manifests(None)?;
    let by_name: BTreeMap<String, _> = manifests
        .into_iter()
        .map(|m| (m.provider.name.clone(), m))
        .collect();

    let all: Vec<_> = cfg
        .providers
        .iter_all()
        .into_iter()
        .filter(|(n, _)| name_filter.is_none_or(|f| f == n))
        .collect();

    println!("Validating {} configured provider(s)...\n", all.len());
    let mut errors = 0usize;
    let mut warnings = 0usize;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()?;

    for (name, ep) in all {
        let mut issues = Vec::new();
        let mut warns = Vec::new();

        if reqwest::Url::parse(&ep.base_url)
            .map(|u| !matches!(u.scheme(), "http" | "https") || u.host_str().is_none())
            .unwrap_or(true)
        {
            issues.push("malformed base_url".to_string());
        }
        if let Some(t) = &ep.provider_type {
            if ProviderType::parse_str(t).is_err() {
                issues.push(format!("unknown type '{t}'"));
            }
        }
        let mf = by_name.get(&name);
        let env_name = ep
            .api_key_env
            .clone()
            .or_else(|| mf.map(|m| m.provider.api_key_env.clone()))
            .unwrap_or_default();
        let requires_key = mf.map_or(!env_name.is_empty(), |m| m.provider.requires_api_key);
        if requires_key && !env_name.is_empty() {
            let set = std::env::var(&env_name)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .is_some();
            if !set {
                warns.push(format!("key NOT set ({env_name})"));
            }
        }
        if reachability && issues.is_empty() {
            match client.head(&ep.base_url).send().await {
                Ok(_) => {}
                Err(e) => warns.push(format!("unreachable ({e})")),
            }
        }

        if !issues.is_empty() {
            errors += 1;
            println!("  {:<18} ✗ {}", name, issues.join(", "));
        } else if !warns.is_empty() {
            warnings += 1;
            println!("  {:<18} ⚠ {}", name, warns.join(", "));
        } else {
            let key_msg = if requires_key && !env_name.is_empty() {
                "key set"
            } else {
                "no key needed"
            };
            let mf_msg = if mf.is_some() {
                "manifest found"
            } else {
                "custom config"
            };
            println!("  {:<18} ✓ {mf_msg}, {key_msg}, base URL well-formed", name);
        }
    }

    println!("\nResult: {errors} invalid · {warnings} with warnings");
    if errors > 0 {
        bail!("provider validation failed with {errors} error(s)");
    }
    Ok(())
}

pub fn show(name: &str, config_path: Option<&Path>) -> Result<()> {
    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let cfg = Config::load(Some(&target))?;
    let manifests = load_all_manifests(None)?;
    let mf = manifests.iter().find(|m| m.provider.name == name);
    let ep = cfg.providers.get(name);
    if mf.is_none() && ep.is_none() {
        bail!("provider '{name}' not found");
    }
    let ptype = ep
        .and_then(|e| e.provider_type.clone())
        .or_else(|| mf.map(|m| m.provider.r#type.as_str().into()))
        .unwrap_or_else(|| "openai-compatible".into());
    let base_url = ep
        .map(|e| e.base_url.as_str())
        .or_else(|| mf.map(|m| m.provider.base_url.as_str()))
        .unwrap_or("-");
    let env_name = ep
        .and_then(|e| e.api_key_env.clone())
        .or_else(|| mf.map(|m| m.provider.api_key_env.clone()))
        .unwrap_or_default();
    let key_line = if env_name.is_empty() {
        "(none)".to_string()
    } else if let Ok(val) = std::env::var(&env_name) {
        if val.is_empty() {
            format!("{env_name} (not set)")
        } else {
            format!("{env_name} (set, {})", mask_api_key(&val))
        }
    } else {
        format!("{env_name} (not set)")
    };

    println!("Provider: {name}");
    println!("  Type:         {ptype}");
    println!("  Base URL:     {base_url}");
    println!("  API key env:  {key_line}");
    println!(
        "  Manifest:     {}",
        mf.map(|m| m.source_label.as_str()).unwrap_or("(none)")
    );
    if let Some(m) = mf {
        let model_ids: Vec<&str> = m.provider.models.iter().map(|x| x.id.as_str()).collect();
        println!(
            "  Models:       {}",
            if model_ids.is_empty() {
                "(none)".into()
            } else {
                model_ids.join(", ")
            }
        );
    }
    Ok(())
}

pub fn remove(name: &str, yes: bool, config_path: Option<&Path>) -> Result<()> {
    let target = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    if !target.exists() {
        bail!("config file {} does not exist", target.display());
    }
    let cfg = Config::load(Some(&target)).unwrap_or_default();
    if let Ok(store) = SqliteStore::new(&cfg.storage.resolved_path()) {
        if let Ok(conn) = store.pool().get() {
            let active: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sessions WHERE last_provider = ?1 AND status = 'active'",
                    rusqlite::params![name],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if active > 0 {
                eprintln!("WARN provider '{name}' has {active} active session(s)");
            }
        }
    }
    if !yes {
        let ans = prompt(&format!(
            "Remove provider '{name}' from {}? [y/N]: ",
            target.display()
        ))?;
        if !matches!(ans.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("Cancelled.");
            return Ok(());
        }
    }

    let raw = std::fs::read_to_string(&target)?;
    let mut root = match toml::from_str::<toml::Value>(&raw)? {
        toml::Value::Table(t) => t,
        _ => bail!("config root must be a TOML table"),
    };
    let removed = root
        .get_mut("providers")
        .and_then(toml::Value::as_table_mut)
        .and_then(|t| t.remove(name))
        .is_some();
    if !removed {
        bail!(
            "provider '{name}' is not configured in {}",
            target.display()
        );
    }
    let bak = PathBuf::from(format!("{}.ember-bak", target.display()));
    std::fs::copy(&target, &bak)
        .with_context(|| format!("failed to write backup {}", bak.display()))?;
    std::fs::write(&target, toml::to_string_pretty(&root)?)?;
    println!(
        "✓ Removed provider '{name}' from {} (backup: {})",
        target.display(),
        bak.display()
    );
    Ok(())
}

fn prompt(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    Ok(buf.trim().to_string())
}
