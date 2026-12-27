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
    #[serde(default)]
    pub unaccounted_turns: Option<i64>,
    #[serde(default)]
    pub compaction_usd: f64,
    #[serde(default)]
    pub keepalive_usd: f64,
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
    pub total_usd_pct: Option<f64>,
    pub cold_miss_usd_delta: f64,
    pub cold_miss_usd_pct: Option<f64>,
    pub cold_miss_pct_pts: f64,
    pub est_savings_per_1000_turns: Option<f64>,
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
    let span = since_secs.saturating_mul(1000).min(i64::MAX as u64) as i64;
    let window = store.query_savings_window(project_hash, now_ms.saturating_sub(span), now_ms)?;
    let total_usd = window.main_cost_usd + window.compaction_usd + window.keepalive_usd;

    Ok(SavingsSnapshot {
        name: name.to_string(),
        created_at_ms: now_ms,
        window_label: since_label.to_string(),
        window_secs: since_secs,
        project_hash: project_hash.map(String::from),
        sessions: window.sessions,
        turns: window.turns,
        total_usd,
        cold_miss_usd: window.cold_miss_usd,
        cold_miss_pct: if total_usd > 0.0 {
            100.0 * window.cold_miss_usd / total_usd
        } else {
            0.0
        },
        unaccounted_turns: Some(window.unaccounted_turns),
        compaction_usd: window.compaction_usd,
        keepalive_usd: window.keepalive_usd,
        by_model: window.by_model,
        by_provider: window.by_provider,
        by_agent: window.by_agent,
        routes: window.routes,
    })
}

pub fn compute_diff(baseline: &SavingsSnapshot, current: &SavingsSnapshot) -> Result<SavingsDiff> {
    if baseline.project_hash != current.project_hash || baseline.window_secs != current.window_secs
    {
        bail!("savings snapshots must use the same project scope and window duration");
    }
    if baseline.unaccounted_turns.is_some() != current.unaccounted_turns.is_some() {
        bail!("savings snapshots use different accounting versions; recapture the older snapshot");
    }
    let total_usd_delta = current.total_usd - baseline.total_usd;
    let total_usd_pct =
        (baseline.total_usd > 0.0).then(|| (total_usd_delta / baseline.total_usd) * 100.0);
    let cold_miss_usd_delta = current.cold_miss_usd - baseline.cold_miss_usd;
    let cold_miss_usd_pct = (baseline.cold_miss_usd > 0.0)
        .then(|| (cold_miss_usd_delta / baseline.cold_miss_usd) * 100.0);
    let est_savings_per_1000_turns = (baseline.turns > 0
        && current.turns > 0
        && baseline.unaccounted_turns == Some(0)
        && current.unaccounted_turns == Some(0))
    .then(|| {
        1000.0
            * (baseline.total_usd / baseline.turns as f64
                - current.total_usd / current.turns as f64)
    });

    Ok(SavingsDiff {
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
    })
}

pub fn save_snapshot(snap: &SavingsSnapshot) -> Result<PathBuf> {
    if snap.name.is_empty()
        || !snap
            .name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        bail!("snapshot names must contain only letters, digits, dots, hyphens, and underscores");
    }
    let dir = savings_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}-{}.json", snap.name, snap.created_at_ms));
    let mut pending = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(&mut pending, snap)?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(&path)?;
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
                    if best.as_ref().is_none_or(|(b, _)| ts > *b) {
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
        if !existing.iter().any(|snapshot| {
            snapshot.project_hash == ph
                && snapshot.window_secs == dur.as_secs()
                && snapshot.unaccounted_turns.is_some()
        }) {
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
    since: Option<&str>,
    json_output: bool,
) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let ph = project.map(|p| {
        let abs = canonicalize_project_path(p);
        project_hash(&abs.to_string_lossy())
    });

    let duration = since.map(parse_duration).transpose()?;
    let mut snapshots = list_all_snapshots()?;
    snapshots.retain(|snapshot| {
        ph.as_ref()
            .is_none_or(|ph| snapshot.project_hash.as_ref() == Some(ph))
            && duration.is_none_or(|duration| snapshot.window_secs == duration.as_secs())
    });
    let (baseline, current) = if latest {
        let newest = snapshots
            .pop()
            .context("no savings snapshots match the requested project and window")?;
        let earlier = snapshots.into_iter().rev().find(|candidate| {
            candidate.project_hash == newest.project_hash
                && candidate.window_secs == newest.window_secs
                && candidate.unaccounted_turns.is_some() == newest.unaccounted_turns.is_some()
        });
        if let Some(earlier) = earlier {
            (earlier, newest)
        } else {
            let current = capture_snapshot(
                &store,
                "now",
                newest.project_hash.as_deref(),
                &newest.window_label,
                newest.window_secs,
                now_unix_ms(),
            )?;
            (newest, current)
        }
    } else {
        let baseline_name = baseline_name.unwrap_or("baseline");
        let baseline = snapshots
            .iter()
            .rev()
            .find(|snapshot| snapshot.name == baseline_name)
            .with_context(|| {
                format!(
                    "no baseline named '{baseline_name}' matches the requested project and window"
                )
            })?;
        let current = match current_name {
            Some("now") | None => capture_snapshot(
                &store,
                "now",
                baseline.project_hash.as_deref(),
                &baseline.window_label,
                baseline.window_secs,
                now_unix_ms(),
            )?,
            Some(name) => snapshots
                .iter()
                .rev()
                .find(|snapshot| {
                    snapshot.name == name
                        && snapshot.project_hash == baseline.project_hash
                        && snapshot.window_secs == baseline.window_secs
                })
                .cloned()
                .with_context(|| {
                    format!("no snapshot named '{name}' matches the baseline project and window")
                })?,
        };
        (baseline.clone(), current)
    };

    let diff = compute_diff(&baseline, &current)?;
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
        "│ {:<22} ${:>9.2} ${:>9.2} {:>+8.2} ({})\n",
        "Total cost",
        b.total_usd,
        c.total_usd,
        d.total_usd_delta,
        format_percent(d.total_usd_pct)
    ));
    out.push_str(&format!(
        "│ {:<22} ${:>9.2} ${:>9.2} {:>+8.2} ({})\n",
        "Cold-miss cost",
        b.cold_miss_usd,
        c.cold_miss_usd,
        d.cold_miss_usd_delta,
        format_percent(d.cold_miss_usd_pct)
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
    if let Some(value) = d.est_savings_per_1000_turns {
        out.push_str(&format!(
            "│\n│ Estimated savings per 1,000 turns: ${value:.2}\n"
        ));
    } else {
        out.push_str("│\n│ Savings per 1,000 turns unavailable without complete accounting in both windows.\n");
    }
    if c.routes.stay_cold_miss_usd > 0.0 {
        out.push_str(&format!(
            "│ Remaining cold-miss on 'stay' turns: ${:.2}\n",
            c.routes.stay_cold_miss_usd
        ));
    }
    out.push_str("╰───────────────────────────────────────────────────────────────╯\n");
    out
}

fn format_percent(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".into(), |value| format!("{value:+.0}%"))
}
