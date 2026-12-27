mod evidence;
pub mod scenarios;
pub mod types;

use crate::agents::manifest;
use crate::config::Config;
use crate::session::store::{ProviderTotals, SqliteStore};
use crate::util::{ember_home, now_unix_ms, now_unix_nanos};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use types::{ProviderKind, StepObservation, ValidationRun, ValidationScenario};

pub fn validation_dir() -> PathBuf {
    ember_home().join("validation")
}

/// Compute conservative empirical TTL from `(pause_seconds, cache_read_pct)` observations.
/// Finds the largest pause where cache_read_pct > 90% and returns it (conservative bound).
pub fn compute_empirical_ttl(samples: &[(u64, f64)]) -> Option<(u64, Option<u64>)> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by_key(|(p, _)| *p);
    let max_hit = sorted
        .iter()
        .filter(|(_, pct)| *pct > 90.0)
        .map(|(p, _)| *p)
        .max();
    let min_miss = sorted
        .iter()
        .filter(|(_, pct)| *pct < 10.0)
        .map(|(p, _)| *p)
        .min();
    max_hit.map(|h| (h, min_miss))
}

pub fn list() -> Result<()> {
    println!(
        "{:<26} {:<16} {:>5}  Description",
        "Scenario", "Parameters", "Mins"
    );
    for (id, params, mins, desc) in [
        (
            "cache-ttl",
            "--provider --model",
            15,
            "Measure empirical cache TTL for any provider/model",
        ),
        (
            "agent-session",
            "--agent --provider",
            5,
            "Verify headers and session stability for any agent",
        ),
        (
            "cost-cross-check",
            "--provider",
            2,
            "Compare ember 24h totals to provider billing",
        ),
        (
            "routing-savings",
            "--provider --warm-model --cold-tier-model",
            30,
            "Measure baseline vs cache_aware routing savings",
        ),
        (
            "cross-project-isolation",
            "(any)",
            3,
            "Verify two projects' sessions stay independent",
        ),
        (
            "compaction-trigger",
            "(any)",
            10,
            "Verify compaction fires above trigger_tokens",
        ),
        (
            "keepalive",
            "--provider",
            6,
            "Verify keepalive keeps implicit cache warm on idle",
        ),
    ] {
        println!("{id:<26} {params:<16} {mins:>4}m  {desc}");
    }
    Ok(())
}

pub fn discover() -> Result<()> {
    let cfg = Config::load(None)?;
    println!("Providers configured:");
    for (name, ep) in cfg.providers.iter_all() {
        let kind = ep.provider_type.as_deref().unwrap_or("builtin");
        println!("  ✓ {name:<18} ({kind}, {})", ep.base_url);
    }

    let agents = manifest::discover_system_agents();
    println!("\nAgents detected:");
    if agents.is_empty() {
        println!("  (none detected — use `ember wrap <cmd>` for any agent)");
    } else {
        for a in &agents {
            let icon = if a.category == "standard" {
                "✓"
            } else {
                "·"
            };
            println!("  {icon} {:<18} ({})", a.name, a.category);
        }
    }

    println!("\nSuggested validation sequence:\n");
    let mut step = 1;
    if let Some(first_agent) = agents.first() {
        println!(
            "{step}. ember validation run agent-session --agent {} --provider openai",
            first_agent.name
        );
        step += 1;
    }
    println!("{step}. ember validation run cache-ttl --provider anthropic --model anthropic/claude-sonnet-4-5");
    step += 1;
    println!("{step}. ember validation run cache-ttl --provider gemini --model gemini/helium");
    step += 1;
    println!("{step}. ember validation run cost-cross-check --provider anthropic");
    step += 1;
    println!("{step}. ember validation run routing-savings --provider gemini --warm-model gemini/helium --cold-tier-model gemini/hydrogen");
    Ok(())
}

pub fn load_custom_scenario(path: &Path) -> Result<ValidationScenario> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read scenario file {}", path.display()))?;
    if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("toml"))
        .unwrap_or(false)
    {
        toml::from_str(&raw).context("invalid scenario TOML")
    } else {
        serde_json::from_str(&raw).context("invalid scenario JSON")
    }
}

pub fn make_run_id(scenario: &str) -> String {
    let scenario: String = scenario
        .chars()
        .take(80)
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect();
    format!("run_{scenario}_{:x}", now_unix_nanos())
}

pub fn save_run(run: &ValidationRun) -> Result<PathBuf> {
    let dir = validation_dir();
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", run.run_id));
    let mut pending = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(&mut pending, run)?;
    pending.as_file().sync_all()?;
    pending.persist(&path)?;
    Ok(path)
}

pub fn save_cross_check(provider: &str, result: &CostComparison) -> Result<PathBuf> {
    let dir = validation_dir();
    std::fs::create_dir_all(&dir)?;
    let ts = now_unix_ms();
    let path = dir.join(format!("cost-cross-check-{provider}-{ts}.json"));
    std::fs::write(&path, serde_json::to_string_pretty(result)?)?;
    Ok(path)
}

pub fn latest_cross_check_ts(provider: &str) -> Option<i64> {
    let dir = validation_dir();
    let prefix = format!("cost-cross-check-{provider}-");
    let entries = std::fs::read_dir(dir).ok()?;
    let mut best: Option<i64> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if let Some(rest) = name
            .strip_prefix(&prefix)
            .and_then(|s| s.strip_suffix(".json"))
        {
            if let Ok(ts) = rest.parse::<i64>() {
                best = Some(best.map_or(ts, |b| b.max(ts)));
            }
        }
    }
    best
}

pub fn load_run(run_id: &str) -> Result<ValidationRun> {
    let path = validation_dir().join(format!("{run_id}.json"));
    let raw = std::fs::read_to_string(&path)
        .with_context(|| format!("validation run '{run_id}' not found at {}", path.display()))?;
    serde_json::from_str(&raw).context("failed to parse validation run JSON")
}

#[derive(Debug, Default)]
pub struct RunOptions<'a> {
    pub auto: bool,
    pub dry_run: bool,
    pub provider: Option<&'a str>,
    pub agent: Option<&'a str>,
    pub model: Option<&'a str>,
    pub warm_model: Option<&'a str>,
    pub cold_tier_model: Option<&'a str>,
    pub duration_mins: Option<u32>,
    pub scenario_file: Option<&'a Path>,
}

fn resolve_scenario(id: &str, opts: &RunOptions<'_>) -> Result<ValidationScenario> {
    if let Some(sf) = opts.scenario_file {
        return load_custom_scenario(sf);
    }
    let normalized = match id {
        "anthropic-cache-ttl" | "gemini-cache-ttl" => "cache-ttl",
        "claude-code-session" | "gemini-cli-session" => "agent-session",
        "keepalive-anthropic" => "keepalive",
        other => other,
    };
    if let Some(mut s) = scenarios::find(id) {
        if let Some(d) = opts.duration_mins {
            s.estimated_minutes = d;
        }
        return Ok(s);
    }
    let prov_label = opts.provider.unwrap_or("openai");
    let model_label = opts.model.unwrap_or("<model>");
    let agent_label = opts.agent.unwrap_or("default");
    let mins = opts.duration_mins.unwrap_or(match normalized {
        "cache-ttl" => 15,
        "agent-session" => 5,
        "routing-savings" => 30,
        "keepalive" => 6,
        _ => 5,
    });
    match normalized {
        "cache-ttl" => Ok(ValidationScenario {
            id: format!("cache-ttl-{prov_label}"),
            name: format!("Empirical Cache TTL ({prov_label}/{model_label})"),
            description: format!(
                "Measure empirical prompt-cache TTL for {prov_label} model {model_label}."
            ),
            provider: parse_provider_kind(prov_label),
            estimated_minutes: mins,
            prerequisites: vec![
                format!("Provider '{prov_label}' configured in ~/.ember/default-config.toml"),
                "ember daemon running".into(),
            ],
            steps: vec![
                types::ValidationStep {
                    title: "Turn 1 — warm cache baseline".into(),
                    instruction: format!("Send a message to {model_label} via ember."),
                    wait_for: types::WaitCondition::WaitForTurn { count: 1 },
                    expected: Some("Baseline turn recorded.".into()),
                    capture: None,
                },
                types::ValidationStep {
                    title: "Turns 2–6 — increasing pauses (30s, 60s, 90s, 150s, 240s)".into(),
                    instruction: "Send follow-ups on the same session after each pause.".into(),
                    wait_for: types::WaitCondition::WaitForTurn { count: 5 },
                    expected: Some(
                        "Largest pause with >90% cache_read approximates empirical TTL.".into(),
                    ),
                    capture: None,
                },
            ],
            success_criteria: vec![types::SuccessCriterion {
                description: "Empirical TTL identified from hit/miss inflection".into(),
                check_key: "empirical_ttl".into(),
            }],
        }),
        "agent-session" => Ok(ValidationScenario {
            id: format!("agent-session-{agent_label}"),
            name: format!("Agent Session Stability ({agent_label})"),
            description: format!(
                "Verify agent '{agent_label}' routes through ember with stable session IDs."
            ),
            provider: parse_provider_kind(prov_label),
            estimated_minutes: mins,
            prerequisites: vec![
                format!(
                    "Agent '{agent_label}' configured or launched via `ember wrap {agent_label}`"
                ),
                "ember daemon running".into(),
            ],
            steps: vec![types::ValidationStep {
                title: "Send 3 consecutive turns".into(),
                instruction: format!("In {agent_label}, send 3 short messages in one session."),
                wait_for: types::WaitCondition::WaitForTurn { count: 3 },
                expected: Some(format!(
                    "3/3 turns share agent={agent_label}, project_hash, and session ID."
                )),
                capture: None,
            }],
            success_criteria: vec![types::SuccessCriterion {
                description: "No session fragmentation across 3 turns".into(),
                check_key: "session_stable".into(),
            }],
        }),
        "routing-savings" => {
            let warm = opts.warm_model.or(opts.model).unwrap_or("<warm-model>");
            let cold = opts.cold_tier_model.unwrap_or("<cold-tier-model>");
            Ok(ValidationScenario {
                id: format!("routing-savings-{prov_label}"),
                name: format!("Routing Savings ({warm} -> {cold})"),
                description: format!(
                    "Compare baseline spend on {warm} against cache_aware routing to {cold}."
                ),
                provider: parse_provider_kind(prov_label),
                estimated_minutes: mins,
                prerequisites: vec![
                    format!("Both '{warm}' and '{cold}' configured in [pricing]"),
                    "ember daemon running".into(),
                ],
                steps: vec![
                    types::ValidationStep {
                        title: "Run A — baseline (routing off)".into(),
                        instruction: format!("Run `ember savings snapshot --name baseline` after sending turns on {warm}."),
                        wait_for: types::WaitCondition::WaitForUserConfirm,
                        expected: Some("Baseline snapshot saved.".into()),
                        capture: None,
                    },
                    types::ValidationStep {
                        title: "Run B — cache_aware routing on".into(),
                        instruction: format!("Enable routing to {cold}, run same workload, then `ember savings report --baseline baseline --current now`."),
                        wait_for: types::WaitCondition::WaitForUserConfirm,
                        expected: Some("Cold-miss USD and total USD decrease.".into()),
                        capture: None,
                    },
                ],
                success_criteria: vec![types::SuccessCriterion {
                    description: "Savings report shows route switches and cost delta".into(),
                    check_key: "savings_positive".into(),
                }],
            })
        }
        "keepalive" => Ok(scenarios::keepalive_anthropic::build()),
        _ => bail!("unknown validation scenario '{id}'. Run: ember validation list"),
    }
}

fn parse_provider_kind(name: &str) -> ProviderKind {
    match name {
        "anthropic" => ProviderKind::Anthropic,
        "gemini" => ProviderKind::Gemini,
        "openai" => ProviderKind::OpenAi,
        _ => ProviderKind::Any,
    }
}

pub async fn run(scenario_id: &str, opts: RunOptions<'_>) -> Result<()> {
    if scenario_id == "cost-cross-check" {
        let prov = opts.provider.unwrap_or("anthropic");
        return run_cost_cross_check(prov, opts.auto, opts.dry_run);
    }

    let scenario = resolve_scenario(scenario_id, &opts)?;
    println!("╭─ ember validation: {} ─╮", scenario.id);
    println!("│ {}", scenario.description);
    println!("│ Estimated time: ~{} min", scenario.estimated_minutes);
    println!("│ Prerequisites:");
    for p in &scenario.prerequisites {
        println!("│   • {p}");
    }
    println!("╰────────────────────────────────────────────────────────╯");

    if opts.dry_run {
        println!(
            "\n[dry-run] Would execute {} step(s):",
            scenario.steps.len()
        );
        for (i, s) in scenario.steps.iter().enumerate() {
            println!("  {}. {} — {}", i + 1, s.title, s.instruction);
        }
        return Ok(());
    }

    if !opts.auto {
        print!("Continue? [y/N]: ");
        io::stdout().flush()?;
        let mut ans = String::new();
        io::stdin().read_line(&mut ans)?;
        let a = ans.trim().to_ascii_lowercase();
        if a != "y" && a != "yes" {
            println!("Aborted.");
            return Ok(());
        }
    }

    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let scope = evidence::Scope::new(&scenario, &opts)?;
    let started_ms = now_unix_ms();
    let run_id = make_run_id(&scenario.id);
    let minutes = opts.duration_mins.unwrap_or(scenario.estimated_minutes);
    if minutes == 0 || minutes > 1440 {
        bail!("validation duration must be between 1 and 1440 minutes");
    }
    let deadline =
        tokio::time::Instant::now() + std::time::Duration::from_secs(u64::from(minutes) * 60);
    let mut cursor = evidence::cursor(&store)?;
    let mut record = ValidationRun {
        run_id: run_id.clone(),
        scenario_id: scenario.id.clone(),
        provider: Some(
            opts.provider
                .unwrap_or(scenario.provider.as_str())
                .to_owned(),
        ),
        started_at_ms: started_ms,
        completed_at_ms: None,
        status: "running".into(),
        summary: String::new(),
        observations: Vec::new(),
        details: json!({}),
    };
    save_run(&record)?;
    let mut batches = Vec::with_capacity(scenario.steps.len());
    let mut captures = Vec::with_capacity(scenario.steps.len());

    for (idx, step) in scenario.steps.iter().enumerate() {
        println!(
            "
[Step {}/{} — {}]",
            idx + 1,
            scenario.steps.len(),
            step.title
        );
        println!("  {}", step.instruction);
        if let Some(expected) = &step.expected {
            println!("  Expected: {expected}");
        }
        let (status, notes, turns) = match step.wait_for {
            types::WaitCondition::WaitForTurn { count } if (1..=1024).contains(&count) => {
                let turns =
                    evidence::wait_for_turns(&store, &scope, cursor, started_ms, count, deadline)
                        .await?;
                let status = if turns.len() == count {
                    "passed"
                } else {
                    "failed"
                };
                (
                    status,
                    format!("Recorded {} of {count} matching turns.", turns.len()),
                    turns,
                )
            }
            types::WaitCondition::WaitForTurn { .. } => {
                ("failed", "Invalid requested turn count.".into(), Vec::new())
            }
            types::WaitCondition::WaitForMinutes { minutes } => {
                let duration = std::time::Duration::from_secs(minutes.saturating_mul(60));
                let ready = tokio::time::Instant::now()
                    .checked_add(duration)
                    .filter(|ready| ready <= &deadline);
                if let Some(ready) = ready {
                    let after_ms = now_unix_ms()
                        .saturating_add(duration.as_millis().min(i64::MAX as u128) as i64)
                        .saturating_sub(750);
                    tokio::time::sleep_until(ready).await;
                    if step.capture.is_some() {
                        println!("  Waiting for the follow-up turn.");
                        let turns =
                            evidence::wait_for_turns(&store, &scope, cursor, after_ms, 1, deadline)
                                .await?;
                        let (status, notes) = if turns.is_empty() {
                            ("failed", "No follow-up turn before the run deadline.")
                        } else {
                            ("passed", "Recorded the follow-up turn after the pause.")
                        };
                        (status, notes.into(), turns)
                    } else {
                        let during_pause =
                            evidence::scan(&store, &scope, cursor, started_ms).await?;
                        cursor = evidence::last_cursor(cursor, &during_pause);
                        if during_pause.is_empty() {
                            (
                                "passed",
                                format!("Observed a {minutes}-minute idle period."),
                                Vec::new(),
                            )
                        } else {
                            (
                                "failed",
                                "Matching turns arrived during the required idle period.".into(),
                                Vec::new(),
                            )
                        }
                    }
                } else {
                    (
                        "failed",
                        "The required pause would exceed the run deadline.".into(),
                        Vec::new(),
                    )
                }
            }
            types::WaitCondition::WaitForUserConfirm if opts.auto => (
                "skipped",
                "This step needs interactive confirmation.".into(),
                Vec::new(),
            ),
            types::WaitCondition::WaitForUserConfirm => {
                print!("  Enter 'yes' once completed, or 'skip': ");
                io::stdout().flush()?;
                let mut line = String::new();
                io::stdin().read_line(&mut line)?;
                if matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    (
                        "passed",
                        "Confirmed by user.".into(),
                        evidence::scan(&store, &scope, cursor, started_ms).await?,
                    )
                } else {
                    ("skipped", "No confirmation received.".into(), Vec::new())
                }
            }
        };
        cursor = evidence::last_cursor(cursor, &turns);
        captures.push(evidence::capture(&turns, step.capture.as_ref()));
        batches.push(turns);
        record.observations.push(StepObservation {
            step_index: idx + 1,
            title: step.title.clone(),
            status: status.into(),
            notes,
            timestamp_ms: now_unix_ms(),
        });
        record.details = json!({"steps": captures});
        save_run(&record)?;
        if status == "failed" {
            break;
        }
    }

    let criteria = evidence::evaluate(&scenario, &opts, &scope, &batches, &store, started_ms)?;
    let steps_passed = record
        .observations
        .iter()
        .filter(|step| step.status == "passed")
        .count();
    let criteria_passed = criteria
        .iter()
        .filter(|criterion| criterion.status == "passed")
        .count();
    record.completed_at_ms = Some(now_unix_ms());
    record.status = if record
        .observations
        .iter()
        .any(|step| step.status == "failed")
        || criteria
            .iter()
            .any(|criterion| criterion.status == "failed")
    {
        "fail"
    } else if steps_passed == scenario.steps.len()
        && !criteria.is_empty()
        && criteria_passed == criteria.len()
    {
        "pass"
    } else {
        "unverified"
    }
    .into();
    record.summary = format!(
        "Completed {}/{} steps and verified {}/{} criteria.",
        steps_passed,
        scenario.steps.len(),
        criteria_passed,
        criteria.len()
    );
    record.details = json!({"steps": captures, "criteria": criteria});

    let saved = save_run(&record)?;
    println!(
        "\nResult: {} — {}",
        record.status.to_uppercase(),
        record.summary
    );
    println!("Run ID: {run_id}");
    println!("Saved to: {}", saved.display());
    if record.status != "pass" {
        bail!("validation {} for {run_id}", record.status);
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConsoleTotals {
    pub input_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_create_tokens: i64,
    pub output_tokens: i64,
    #[serde(default)]
    pub total_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CostComparison {
    pub provider: String,
    pub compared_at_ms: i64,
    pub ember: ProviderTotals,
    pub console: ConsoleTotals,
    pub delta_input: i64,
    pub delta_cache_read: i64,
    pub delta_cache_create: i64,
    pub delta_output: i64,
    pub delta_usd: Option<f64>,
    pub status: String,
}

pub fn compare_totals(
    provider: &str,
    ember: ProviderTotals,
    console: ConsoleTotals,
) -> CostComparison {
    let delta_input = ember.input_tokens - console.input_tokens;
    let delta_cache_read = ember.cache_read_tokens - console.cache_read_tokens;
    let delta_cache_create = ember.cache_create_tokens - console.cache_create_tokens;
    let delta_output = ember.output_tokens - console.output_tokens;
    let delta_usd = console.total_usd.map(|c| ember.total_usd - c);

    let max_tok_delta = delta_input
        .abs()
        .max(delta_cache_read.abs())
        .max(delta_cache_create.abs())
        .max(delta_output.abs());
    let status = if ember.unaccounted_turns > 0 {
        "partial".to_string()
    } else if max_tok_delta <= 10 {
        "pass".to_string()
    } else {
        "diff".to_string()
    };

    CostComparison {
        provider: provider.to_string(),
        compared_at_ms: now_unix_ms(),
        ember,
        console,
        delta_input,
        delta_cache_read,
        delta_cache_create,
        delta_output,
        delta_usd,
        status,
    }
}

pub fn format_comparison(c: &CostComparison) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Cost Cross-Check ({}) — {}\n\n",
        c.provider,
        c.status.to_uppercase()
    ));
    if c.ember.unaccounted_turns > 0 {
        out.push_str(&format!(
            "{} Ember turn(s) have incomplete accounting.\n\n",
            c.ember.unaccounted_turns
        ));
    }
    out.push_str(&format!(
        "{:<18} {:>12} {:>12} {:>12}\n",
        "Metric", "Ember", "Console", "Delta"
    ));
    out.push_str(&format!(
        "{:<18} {:>12} {:>12} {:>+12}\n",
        "Input tokens", c.ember.input_tokens, c.console.input_tokens, c.delta_input
    ));
    out.push_str(&format!(
        "{:<18} {:>12} {:>12} {:>+12}\n",
        "Cache read", c.ember.cache_read_tokens, c.console.cache_read_tokens, c.delta_cache_read
    ));
    out.push_str(&format!(
        "{:<18} {:>12} {:>12} {:>+12}\n",
        "Cache write",
        c.ember.cache_create_tokens,
        c.console.cache_create_tokens,
        c.delta_cache_create
    ));
    out.push_str(&format!(
        "{:<18} {:>12} {:>12} {:>+12}\n",
        "Output tokens", c.ember.output_tokens, c.console.output_tokens, c.delta_output
    ));
    if let (Some(console_usd), Some(delta_usd)) = (c.console.total_usd, c.delta_usd) {
        out.push_str(&format!(
            "{:<18} {:>11.2} {:>11.2} {:>+12.2}\n",
            "Total cost ($)", c.ember.total_usd, console_usd, delta_usd
        ));
    } else {
        out.push_str(&format!(
            "{:<18} {:>11.2} {:>12} {:>12}\n",
            "Total cost ($)", c.ember.total_usd, "-", "-"
        ));
    }
    out
}

pub fn console_url_for(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("https://console.anthropic.com/usage"),
        "gemini" => Some("https://aistudio.google.com/usage"),
        "openai" => Some("https://platform.openai.com/usage"),
        _ => None,
    }
}

fn run_cost_cross_check(provider: &str, auto: bool, dry_run: bool) -> Result<()> {
    let cfg = Config::load(None)?;
    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let since_24h = now_unix_ms().saturating_sub(24 * 3600 * 1000);
    let ember_totals = store
        .query_provider_totals(since_24h, Some(provider))?
        .into_iter()
        .next()
        .unwrap_or_else(|| ProviderTotals {
            provider: provider.to_string(),
            ..Default::default()
        });

    let Some(console_url) = console_url_for(provider) else {
        println!(
            "Provider '{provider}' has no built-in billing console URL — marking cross-check as unverifiable."
        );
        println!(
            "Ember 24h totals: {} turns, input={}, cache_read={}, output={}, cost=${:.2}",
            ember_totals.turns,
            ember_totals.input_tokens,
            ember_totals.cache_read_tokens,
            ember_totals.output_tokens,
            ember_totals.total_usd
        );
        return Ok(());
    };

    println!("╭─ ember validation: cost-cross-check ({provider}) ─╮");
    println!("│ Compare ember's last 24h totals against {console_url}");
    println!(
        "│ Ember 24h turns: {} | total: ${:.2}",
        ember_totals.turns, ember_totals.total_usd
    );
    println!("╰────────────────────────────────────────────────────────╯");

    if auto || dry_run {
        println!(
            "Non-interactive mode: run `ember costs compare --provider {provider} --from-console-file <export.json>` to diff against a provider export."
        );
        if auto && !dry_run {
            bail!("billing cross-check requires a provider export");
        }
        return Ok(());
    }

    let read_i64 = |label: &str| -> Result<i64> {
        print!("  {label}: ");
        io::stdout().flush()?;
        let mut s = String::new();
        io::stdin().read_line(&mut s)?;
        let cleaned = s.trim().replace(',', "");
        let count = cleaned
            .parse::<i64>()
            .with_context(|| format!("invalid token count '{cleaned}'"))?;
        if count < 0 {
            bail!("token counts must be nonnegative");
        }
        Ok(count)
    };

    let console = ConsoleTotals {
        input_tokens: read_i64("Input tokens (uncached)")?,
        cache_read_tokens: read_i64("Cache read tokens")?,
        cache_create_tokens: read_i64("Cache write tokens")?,
        output_tokens: read_i64("Output tokens")?,
        total_usd: None,
    };

    let cmp = compare_totals(provider, ember_totals, console);
    let saved = save_cross_check(provider, &cmp)?;
    println!("\n{}", format_comparison(&cmp));
    println!("Saved to: {}", saved.display());
    if cmp.status != "pass" {
        bail!("billing cross-check {}", cmp.status);
    }
    Ok(())
}

pub fn report(run_id: &str) -> Result<()> {
    let r = load_run(run_id)?;
    println!("Run: {} ({})", r.run_id, r.scenario_id);
    println!("Status: {}", r.status);
    println!("Summary: {}", r.summary);
    for o in &r.observations {
        println!(
            "  [{}] step {}: {} — {}",
            o.status, o.step_index, o.title, o.notes
        );
    }
    Ok(())
}

pub fn export(run_id: &str, format: &str) -> Result<()> {
    let r = load_run(run_id)?;
    if format != "md" && format != "markdown" {
        bail!("unsupported export format '{format}' (expected 'md')");
    }
    println!("{}", export_run_markdown(&r));
    Ok(())
}

pub fn export_run_markdown(r: &ValidationRun) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Validation Run: `{}`\n\n", r.run_id));
    out.push_str(&format!("- **Scenario:** `{}`\n", r.scenario_id));
    out.push_str(&format!(
        "- **Provider:** `{}`\n",
        r.provider.as_deref().unwrap_or("any")
    ));
    out.push_str(&format!("- **Status:** `{}`\n", r.status));
    out.push_str(&format!("- **Summary:** {}\n\n", r.summary));
    out.push_str("| Step | Title | Status | Notes |\n|---|---|---|---|\n");
    for o in &r.observations {
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            o.step_index, o.title, o.status, o.notes
        ));
    }
    out
}
