use crate::config::Config;
use crate::session::key::project_hash;
use crate::session::store::{ModelAttributionRow, ProviderTotals, RouteCounts, SqliteStore};
use crate::util::{canonicalize_project_path, ember_home, now_unix_ms, parse_duration};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavingsSnapshot {
    pub name: String,
    pub created_at_ms: i64,
    pub window_label: String,
    pub window_secs: u64,
    pub project_hash: Option<String>,
    pub sessions: i64,
    pub turns: i64,
    pub total_usd: f64,
    pub cold_miss_usd: f64,
    pub cold_miss_pct: f64,
    pub by_model: Vec<ModelAttributionRow>,
    #[serde(default)]
    pub by_provider: Vec<ProviderTotals>,
    #[serde(default)]
    pub by_agent: Vec<(String, i64)>,
    pub routes: RouteCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavingsDiff {
    pub baseline_name: String,
    pub current_name: String,
    pub sessions_delta: i64,
    pub turns_delta: i64,
    pub total_usd_delta: f64,
    pub total_usd_pct: f64,
    pub cold_miss_usd_delta: f64,
    pub cold_miss_usd_pct: f64,
    pub cold_miss_pct_pts: f64,
    pub est_savings_per_1000_turns: f64,
    pub current_routes: RouteCounts,
    pub current_turns: i64,
}

pub fn savings_dir() -> PathBuf {
    ember_home().join("savings")
}

pub fn capture_snapshot(
    store: &SqliteStore,
    name: &str,
    project_hash: Option<&str>,
    since_label: &str,
    since_secs: u64,
    now_ms: i64,
) -> Result<SavingsSnapshot> {
    let cutoff = now_ms.saturating_sub((since_secs as i64) * 1000);
    let totals = store.query_window_totals(project_hash, cutoff)?;
    let traffic = store.query_traffic_summary(cutoff)?;
    let routes = store.query_route_counts(project_hash, cutoff)?;
    let by_provider = store.query_provider_totals(cutoff, None)?;
    let by_model = if let Some(ph) = project_hash {
        store.query_attribution_by_model(ph, cutoff)?
    } else {
        Vec::new()
    };

    Ok(SavingsSnapshot {
        name: name.to_string(),
        created_at_ms: now_ms,
        window_label: since_label.to_string(),
        window_secs: since_secs,
        project_hash: project_hash.map(String::from),
        sessions: totals.sessions,
        turns: totals.turns,
        total_usd: totals.total_usd,
        cold_miss_usd: totals.cold_miss_usd,
        cold_miss_pct: totals.cold_miss_pct,
        by_model,
        by_provider,
        by_agent: traffic.by_agent,
        routes,
    })
}

pub fn compute_diff(baseline: &SavingsSnapshot, current: &SavingsSnapshot) -> SavingsDiff {
    let total_usd_delta = current.total_usd - baseline.total_usd;
    let total_usd_pct = if baseline.total_usd > 0.0 {
        (total_usd_delta / baseline.total_usd) * 100.0
    } else {
        0.0
    };
    let cold_miss_usd_delta = current.cold_miss_usd - baseline.cold_miss_usd;
    let cold_miss_usd_pct = if baseline.cold_miss_usd > 0.0 {
        (cold_miss_usd_delta / baseline.cold_miss_usd) * 100.0
    } else {
        0.0
    };
    let est_savings_per_1000_turns = if current.turns > 0 {
        ((-total_usd_delta) / current.turns as f64) * 1000.0
    } else {
        0.0
    };

    SavingsDiff {
        baseline_name: baseline.name.clone(),
        current_name: current.name.clone(),
        sessions_delta: current.sessions - baseline.sessions,
        turns_delta: current.turns - baseline.turns,
        total_usd_delta,
        total_usd_pct,
        cold_miss_usd_delta,
        cold_miss_usd_pct,
        cold_miss_pct_pts: current.cold_miss_pct - baseline.cold_miss_pct,
        est_savings_per_1000_turns,
        current_routes: current.routes.clone(),
        current_turns: current.turns,
    }
}

pub fn save_snapshot(snap: &SavingsSnapshot) -> Result<PathBuf> {
    let dir = savings_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}-{}.json", snap.name, snap.created_at_ms));
    std::fs::write(&path, serde_json::to_string_pretty(snap)?)?;
    Ok(path)
}

pub fn load_named_snapshot(name: &str) -> Result<SavingsSnapshot> {
    let dir = savings_dir();
    let prefix = format!("{name}-");
    let mut best: Option<(i64, PathBuf)> = None;
    if dir.exists() {
        for entry in std::fs::read_dir(&dir)?.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if let Some(rest) = fname
                .strip_prefix(&prefix)
                .and_then(|s| s.strip_suffix(".json"))
            {
                if let Ok(ts) = rest.parse::<i64>() {
                    if best.as_ref().map_or(true, |(b, _)| ts > *b) {
                        best = Some((ts, entry.path()));
                    }
                }
            }
        }
    }
    let Some((_, path)) = best else {
        bail!("savings snapshot '{name}' not found in {}", dir.display());
    };
    let raw = std::fs::read_to_string(&path)?;
    serde_json::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))
}

pub fn list_all_snapshots() -> Result<Vec<SavingsSnapshot>> {
    let dir = savings_dir();
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(snap) = serde_json::from_str::<SavingsSnapshot>(&raw) {
                    out.push(snap);
                }
            }
        }
    }
    out.sort_by_key(|s| s.created_at_ms);
    Ok(out)
}

pub fn snapshot_cmd(
    name: Option<&str>,
    project: Option<&Path>,
    since: &str,
    auto: bool,
) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let dur = parse_duration(since)?;
    let ph = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });
    let snap_name = if auto {
        let existing = list_all_snapshots()?;
        if existing.is_empty() {
            "baseline".to_string()
        } else {
            format!("auto-{since}")
        }
    } else {
        name.unwrap_or("snapshot").to_string()
    };

    let snap = capture_snapshot(
        &store,
        &snap_name,
        ph.as_deref(),
        since,
        dur.as_secs(),
        now_unix_ms(),
    )?;
    let saved = save_snapshot(&snap)?;

    println!("Snapshot created: {}", saved.display());
    println!(
        "  Window:     {} ({}s)",
        snap.window_label, snap.window_secs
    );
    println!("  Sessions:   {}", snap.sessions);
    println!("  Turns:      {}", snap.turns);
    println!("  Total cost: ${:.2}", snap.total_usd);
    println!(
        "  Cold-miss:  ${:.2} ({:.0}%)",
        snap.cold_miss_usd, snap.cold_miss_pct
    );
    if !snap.by_provider.is_empty() {
        let p_str = snap
            .by_provider
            .iter()
            .map(|p| format!("{}={} turns/${:.2}", p.provider, p.turns, p.total_usd))
            .collect::<Vec<_>>()
            .join(", ");
        println!("  By provider: {p_str}");
    }
    if !snap.by_agent.is_empty() {
        let a_str = snap
            .by_agent
            .iter()
            .map(|(a, n)| format!("{a}={n}"))
            .collect::<Vec<_>>()
            .join(", ");
        println!("  By agent:    {a_str}");
    }
    if !snap.by_model.is_empty() {
        println!("  Per model:");
        for m in &snap.by_model {
            println!(
                "    {}: {} turns, ${:.2}, {:.0}% miss",
                m.model_used, m.turns, m.total_usd, m.miss_pct
            );
        }
    }
    Ok(())
}

pub fn report_cmd(
    baseline_name: Option<&str>,
    current_name: Option<&str>,
    latest: bool,
    project: Option<&Path>,
    since: &str,
    json_output: bool,
) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let ph = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });

    let (baseline, current) = if latest {
        let snaps = list_all_snapshots()?;
        if snaps.len() < 2 {
            if let Some(first) = snaps.into_iter().next() {
                let dur = parse_duration(since)?;
                let cur = capture_snapshot(
                    &store,
                    "now",
                    ph.as_deref(),
                    since,
                    dur.as_secs(),
                    now_unix_ms(),
                )?;
                (first, cur)
            } else {
                bail!(
                    "no savings snapshots found. Run: ember savings snapshot --name before-routing"
                );
            }
        } else {
            let b = snaps[0].clone();
            let c = snaps[snaps.len() - 1].clone();
            (b, c)
        }
    } else {
        let b_name = baseline_name.unwrap_or("baseline");
        let b = load_named_snapshot(b_name)?;
        let c = match current_name {
            Some("now") | None => {
                let dur = parse_duration(since)?;
                capture_snapshot(
                    &store,
                    "now",
                    ph.as_deref(),
                    since,
                    dur.as_secs(),
                    now_unix_ms(),
                )?
            }
            Some(cn) => load_named_snapshot(cn)?,
        };
        (b, c)
    };

    let diff = compute_diff(&baseline, &current);
    if json_output {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "baseline": baseline,
                "current": current,
                "diff": diff,
            }))?
        );
        return Ok(());
    }

    print!("{}", format_savings_report(&baseline, &current, &diff));
    Ok(())
}

pub fn format_savings_report(b: &SavingsSnapshot, c: &SavingsSnapshot, d: &SavingsDiff) -> String {
    let mut out = String::new();
    out.push_str("╭─ Savings Report ──────────────────────────────────────────────╮\n");
    out.push_str(&format!("│ Baseline: {} ({})\n", b.name, b.window_label));
    out.push_str(&format!("│ Current:  {} ({})\n", c.name, c.window_label));
    out.push_str("│\n");
    out.push_str(&format!(
        "│ {:<22} {:>10} {:>10} {:>18}\n",
        "Metric", "Baseline", "Current", "Change"
    ));
    out.push_str(&format!(
        "│ {:<22} {:>10} {:>10} {:>+18}\n",
        "Sessions", b.sessions, c.sessions, d.sessions_delta
    ));
    out.push_str(&format!(
        "│ {:<22} {:>10} {:>10} {:>+18}\n",
        "Turns", b.turns, c.turns, d.turns_delta
    ));
    out.push_str(&format!(
        "│ {:<22} ${:>9.2} ${:>9.2} {:>+8.2} ({:+.0}%)\n",
        "Total cost", b.total_usd, c.total_usd, d.total_usd_delta, d.total_usd_pct
    ));
    out.push_str(&format!(
        "│ {:<22} ${:>9.2} ${:>9.2} {:>+8.2} ({:+.0}%)\n",
        "Cold-miss cost",
        b.cold_miss_usd,
        c.cold_miss_usd,
        d.cold_miss_usd_delta,
        d.cold_miss_usd_pct
    ));
    out.push_str(&format!(
        "│ {:<22} {:>9.0}% {:>9.0}% {:>+13.0} pts\n",
        "Cold-miss %", b.cold_miss_pct, c.cold_miss_pct, d.cold_miss_pct_pts
    ));

    let denom = c.turns.max(1) as f64;
    out.push_str("│\n│ Routing decisions:\n");
    out.push_str(&format!(
        "│   pass_through:  {} turns ({:.0}%)\n",
        c.routes.pass_through,
        (c.routes.pass_through as f64 / denom) * 100.0
    ));
    out.push_str(&format!(
        "│   stay:          {} turns ({:.0}%)\n",
        c.routes.stay,
        (c.routes.stay as f64 / denom) * 100.0
    ));
    out.push_str(&format!(
        "│   switch:        {} turns ({:.0}%)\n",
        c.routes.switch_count,
        (c.routes.switch_count as f64 / denom) * 100.0
    ));
    out.push_str(&format!(
        "│\n│ Estimated savings per 1,000 turns: ${:.2}\n",
        d.est_savings_per_1000_turns
    ));
    if c.routes.stay_cold_miss_usd > 0.0 {
        out.push_str(&format!(
            "│ Remaining cold-miss on 'stay' turns: ${:.2}\n",
            c.routes.stay_cold_miss_usd
        ));
    }
    out.push_str("╰───────────────────────────────────────────────────────────────╯\n");
    out
}
