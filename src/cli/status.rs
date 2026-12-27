use crate::cli::doctor::fmt_uptime;
use crate::config::Config;
use crate::session::state::SessionSnapshot;
use crate::session::store::{SqliteStore, TrafficSummary};
use crate::util::{default_config_path, now_unix_ms, pid_file_path};
use anyhow::Result;
use serde_json::Value;
use std::path::Path;
use std::time::Duration;

pub async fn run(config_path: Option<&Path>, verbose: bool, json_output: bool) -> Result<()> {
    let cfg_path = config_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_config_path);
    let pid = std::fs::read_to_string(pid_file_path())
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    let cfg = Config::load(Some(&cfg_path))?;
    let url = format!("http://{}/_ember/status", cfg.server.bind);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;

    match super::admin_request(client.get(&url), &cfg.server)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let v: Value = resp.json().await?;
            if json_output {
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            let up_ms = v.get("uptime_ms").and_then(|x| x.as_u64()).unwrap_or(0);
            let daemon_pid = v
                .get("pid")
                .and_then(|x| x.as_u64())
                .map(|p| p.to_string())
                .or_else(|| pid.map(|p| p.to_string()))
                .unwrap_or_else(|| "unknown".into());
            println!(
                "Daemon: running (PID {daemon_pid}, {}, uptime {})",
                cfg.server.bind,
                fmt_uptime(up_ms)
            );
            if verbose {
                let sessions: Vec<SessionSnapshot> = v
                    .get("active_sessions")
                    .cloned()
                    .and_then(|s| serde_json::from_value(s).ok())
                    .unwrap_or_default();
                let traffic: Option<TrafficSummary> = v
                    .get("traffic_1h")
                    .cloned()
                    .and_then(|t| serde_json::from_value(t).ok());
                print_verbose(&cfg_path, &sessions, traffic.as_ref());
            }
        }
        _ => {
            if verbose {
                // Fall back to SQLite for recent history even when daemon is stopped.
                let store = SqliteStore::new(&cfg.storage.resolved_path())?;
                let since_5m = now_unix_ms().saturating_sub(300 * 1000);
                let since_1h = now_unix_ms().saturating_sub(3600 * 1000);
                let sessions = store.query_sessions(None, None, Some(since_5m), 20, 0)?;
                let traffic = store.query_traffic_summary(since_1h)?;
                if json_output {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "status": "stopped",
                            "bind": cfg.server.bind,
                            "active_sessions": sessions,
                            "traffic_1h": traffic,
                        }))?
                    );
                    return Ok(());
                }
                println!("Daemon: stopped ({})", cfg.server.bind);
                print_verbose(&cfg_path, &sessions, Some(&traffic));
            } else if json_output {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "status": "stopped",
                        "bind": cfg.server.bind,
                    }))?
                );
            } else {
                println!("ember is not responding at {}", cfg.server.bind);
            }
        }
    }
    Ok(())
}

fn print_verbose(
    cfg_path: &Path,
    active_sessions: &[SessionSnapshot],
    traffic: Option<&TrafficSummary>,
) {
    println!("Config: {}", cfg_path.display());
    println!("\nActive sessions (last 5 min):");
    if active_sessions.is_empty() {
        println!("  (none)");
    } else {
        println!(
            "  {:<36} {:<12} {:<20} {:>5} {:>8} {:>8}",
            "SESSION", "AGENT", "MODEL", "TURNS", "AGE", "COST"
        );
        let now_ms = now_unix_ms();
        for s in active_sessions {
            let age_ms = now_ms.saturating_sub(s.last_turn_at).max(0) as u64;
            println!(
                "  {:<36} {:<12} {:<20} {:>5} {:>8} ${:>6.2}",
                truncate(&s.id, 36),
                truncate(&s.agent, 12),
                truncate(s.last_model.as_deref().unwrap_or("-"), 20),
                s.turn_count,
                fmt_uptime(age_ms),
                s.total_cost_usd
            );
        }
    }

    if let Some(t) = traffic {
        println!("\nRecent activity (last 1h):");
        println!("  Sessions: {}", t.sessions);
        println!("  Turns: {}", t.turns);
        println!(
            "  Cost: ${:.2} (cold-miss: {:.0}%)",
            t.total_usd, t.cold_miss_pct
        );
        if let (Some(ts), Some(agent)) = (t.last_turn_ts, &t.last_turn_agent) {
            let age_ms = now_unix_ms().saturating_sub(ts).max(0) as u64;
            println!("\nLast request: {} ago ({agent})", fmt_uptime(age_ms));
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max.saturating_sub(1)])
    }
}
