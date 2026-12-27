use super::types::ValidationScenario;
use super::{compute_empirical_ttl, RunOptions};
use crate::session::key::project_hash;
use crate::session::store::SqliteStore;
use anyhow::{bail, Result};
use rusqlite::params;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use tokio::time::{self, Duration, Instant};

#[derive(Clone)]
pub(super) struct Scope {
    provider: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    pub project: Option<String>,
}

impl Scope {
    pub(super) fn new(scenario: &ValidationScenario, options: &RunOptions<'_>) -> Result<Self> {
        let project = if scenario.id == "cross-project-isolation" {
            None
        } else {
            Some(project_hash(&std::env::current_dir()?.to_string_lossy()))
        };
        let agent = options.agent.or(match scenario.id.as_str() {
            "claude-code-session" => Some("claude-code"),
            "gemini-cli-session" => Some("gemini-cli"),
            _ => None,
        });
        let provider = options.provider.unwrap_or(scenario.provider.as_str());
        let model = if scenario.id.starts_with("routing-savings") {
            None
        } else {
            options.model
        };
        Ok(Self {
            provider: (provider != "any").then(|| provider.to_owned()),
            agent: agent.map(str::to_owned),
            model: model.map(str::to_owned),
            project,
        })
    }
}

#[derive(Clone, Serialize)]
pub(super) struct Turn {
    id: i64,
    session: String,
    project: String,
    agent: String,
    model: String,
    pause: Option<f64>,
    input: i64,
    cache_read: i64,
    cache_create: i64,
    output: i64,
    cost: f64,
    prediction: String,
    decision: String,
    accounting: String,
    compacted: bool,
    fragile: bool,
}

impl Turn {
    fn has_usage(&self) -> bool {
        matches!(self.accounting.as_str(), "measured" | "missing_pricing")
    }

    fn context(&self) -> i64 {
        self.input
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_create)
    }
}

pub(super) fn cursor(store: &SqliteStore) -> Result<i64> {
    Ok(store
        .pool()
        .get()?
        .query_row("SELECT COALESCE(MAX(id), 0) FROM turns", [], |row| {
            row.get(0)
        })?)
}

pub(super) async fn scan(
    store: &SqliteStore,
    scope: &Scope,
    cursor: i64,
    after_ms: i64,
) -> Result<Vec<Turn>> {
    let store = store.clone();
    let scope = scope.clone();
    tokio::task::spawn_blocking(move || {
        let conn = store.pool().get()?;
        let mut statement = conn.prepare(
            "SELECT id, session_id, project_hash, agent, model_used, pause_seconds,
                    input_tokens, cache_read_tokens, cache_create_tokens, output_tokens, cost_usd,
                    cache_prediction, route_decision, accounting_status, compacted,
                    COALESCE(derived_from_body, 0)
             FROM turns
             WHERE id > ?1 AND ts >= ?2
               AND (?3 IS NULL OR provider = ?3)
               AND (?4 IS NULL OR agent = ?4)
               AND (?5 IS NULL OR project_hash = ?5)
               AND (?6 IS NULL OR model_used = ?6 OR model_requested = ?6
                    OR substr(model_used, instr(model_used, '/') + 1) = ?6
                    OR substr(model_requested, instr(model_requested, '/') + 1) = ?6)
             ORDER BY id LIMIT 1025",
        )?;
        let turns = statement
            .query_map(
                params![
                    cursor,
                    after_ms,
                    scope.provider,
                    scope.agent,
                    scope.project,
                    scope.model
                ],
                |row| {
                    Ok(Turn {
                        id: row.get(0)?,
                        session: row.get(1)?,
                        project: row.get(2)?,
                        agent: row.get(3)?,
                        model: row.get(4)?,
                        pause: row.get(5)?,
                        input: row.get(6)?,
                        cache_read: row.get(7)?,
                        cache_create: row.get(8)?,
                        output: row.get(9)?,
                        cost: row.get(10)?,
                        prediction: row.get(11)?,
                        decision: row.get(12)?,
                        accounting: row.get(13)?,
                        compacted: row.get(14)?,
                        fragile: row.get(15)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if turns.len() > 1024 {
            bail!("too many matching turns; choose a narrower provider, agent, or model");
        }
        Ok(turns)
    })
    .await?
}

pub(super) async fn wait_for_turns(
    store: &SqliteStore,
    scope: &Scope,
    cursor: i64,
    after_ms: i64,
    count: usize,
    deadline: Instant,
) -> Result<Vec<Turn>> {
    loop {
        let mut turns = scan(store, scope, cursor, after_ms).await?;
        if turns.len() >= count {
            turns.truncate(count);
            return Ok(turns);
        }
        if Instant::now() >= deadline {
            return Ok(turns);
        }
        time::sleep_until((Instant::now() + Duration::from_millis(500)).min(deadline)).await;
    }
}

pub(super) fn last_cursor(previous: i64, turns: &[Turn]) -> i64 {
    turns.last().map_or(previous, |turn| turn.id)
}

#[derive(Serialize)]
pub(super) struct Criterion<'a> {
    pub status: &'static str,
    pub key: &'a str,
    pub description: &'a str,
    pub evidence: Value,
}

pub(super) fn evaluate<'a>(
    scenario: &'a ValidationScenario,
    options: &RunOptions<'_>,
    scope: &Scope,
    batches: &[Vec<Turn>],
    store: &SqliteStore,
    started_ms: i64,
) -> Result<Vec<Criterion<'a>>> {
    let turns: Vec<_> = batches.iter().flatten().collect();
    let sessions: BTreeSet<_> = turns.iter().map(|turn| turn.session.as_str()).collect();
    let projects: BTreeSet<_> = turns.iter().map(|turn| turn.project.as_str()).collect();
    let mut keepalive_hits = 0;
    if scenario
        .success_criteria
        .iter()
        .any(|criterion| criterion.check_key == "keepalive_pings_sent")
    {
        for session in &sessions {
            keepalive_hits += store
                .query_session_keepalives(session)?
                .iter()
                .filter(|ping| ping.ts >= started_ms && ping.hit == 1)
                .count();
        }
    }
    let stable = sessions.len() == 1 && turns.iter().all(|turn| !turn.fragile);
    let ttls: Vec<_> = turns
        .iter()
        .filter(|turn| turn.has_usage() && turn.context() > 0)
        .filter_map(|turn| {
            Some((
                turn.pause?.max(0.0) as u64,
                100.0 * turn.cache_read as f64 / turn.context() as f64,
            ))
        })
        .collect();
    let mut criteria = Vec::new();
    for criterion in &scenario.success_criteria {
        let (passed, evidence) = match criterion.check_key.as_str() {
            "session_stable" => (
                observed(turns.len() >= 2, stable),
                json!({"sessions": sessions.len(), "turns": turns.len()}),
            ),
            "single_session_5_turns" => (
                observed(turns.len() >= 5, stable),
                json!({"sessions": sessions.len(), "turns": turns.len()}),
            ),
            "projects_isolated" => (
                observed(
                    turns.len() >= 2,
                    projects.len() == 2
                        && sessions.len() == 2
                        && turns.iter().all(|turn| {
                            turn.session
                                .split_once(':')
                                .is_some_and(|(project, _)| project == turn.project)
                        }),
                ),
                json!({"projects": projects.len(), "sessions": sessions.len()}),
            ),
            "project_header_ok" => (
                observed(
                    !turns.is_empty(),
                    turns
                        .iter()
                        .all(|turn| Some(&turn.project) == scope.project.as_ref()),
                ),
                json!({"project_matches": projects.len() == 1, "turns": turns.len()}),
            ),
            "agent_header_ok" => (
                observed(
                    !turns.is_empty(),
                    turns
                        .iter()
                        .all(|turn| Some(&turn.agent) == scope.agent.as_ref()),
                ),
                json!({"agent": scope.agent, "turns": turns.len()}),
            ),
            "compaction_recorded" => (
                observed(!turns.is_empty(), turns.iter().any(|turn| turn.compacted)),
                json!({"compacted_turns": turns.iter().filter(|turn| turn.compacted).count()}),
            ),
            "keepalive_pings_sent" => (
                observed(!turns.is_empty(), keepalive_hits > 0),
                json!({"keepalive_hits": keepalive_hits}),
            ),
            "post_idle_cache_hit" => {
                let last = batches.last().and_then(|turns| turns.last());
                (
                    last.filter(|turn| turn.has_usage())
                        .map(|turn| stable && turn.cache_read > 0),
                    json!({"cache_read": last.map(|turn| turn.cache_read)}),
                )
            }
            "has_warm_hit" => {
                let eligible: Vec<_> = turns
                    .iter()
                    .filter(|turn| turn.prediction == "warm" && turn.has_usage())
                    .collect();
                (
                    observed(
                        !eligible.is_empty(),
                        eligible.iter().any(|turn| turn.cache_read > 0),
                    ),
                    json!({"warm_turns": eligible.len()}),
                )
            }
            "ttl_prediction_match" => {
                let eligible: Vec<_> = turns
                    .iter()
                    .filter(|turn| {
                        turn.has_usage()
                            && turn.pause.is_some()
                            && matches!(turn.prediction.as_str(), "warm" | "cold")
                    })
                    .collect();
                let complete = ["warm", "cold"]
                    .iter()
                    .all(|kind| eligible.iter().any(|turn| turn.prediction == *kind));
                (
                    observed(
                        complete,
                        stable
                            && eligible
                                .iter()
                                .all(|turn| (turn.prediction == "warm") == (turn.cache_read > 0)),
                    ),
                    json!({"comparable_turns": eligible.len()}),
                )
            }
            "empirical_ttl" => {
                let bound = compute_empirical_ttl(&ttls);
                (
                    bound.and_then(|(hit, miss)| miss.map(|miss| stable && hit < miss)),
                    json!({"bounds_seconds": bound, "samples": ttls.len()}),
                )
            }
            "savings_positive" => evaluate_savings(batches, options),
            _ => (None, json!({"reason": "unrecognized criterion"})),
        };
        criteria.push(Criterion {
            status: match passed {
                Some(true) => "passed",
                Some(false) => "failed",
                None => "unverified",
            },
            key: &criterion.check_key,
            description: &criterion.description,
            evidence,
        });
    }
    Ok(criteria)
}

fn observed(available: bool, passed: bool) -> Option<bool> {
    available.then_some(passed)
}

fn evaluate_savings(batches: &[Vec<Turn>], options: &RunOptions<'_>) -> (Option<bool>, Value) {
    let (Some(baseline), Some(current)) = (batches.first(), batches.get(1)) else {
        return (
            None,
            json!({"reason": "baseline and routed traffic are required"}),
        );
    };
    let baseline_cost = baseline.iter().map(|turn| turn.cost).sum::<f64>();
    let routed_cost = current.iter().map(|turn| turn.cost).sum::<f64>();
    let comparable = !baseline.is_empty()
        && baseline.len() == current.len()
        && baseline
            .iter()
            .chain(current)
            .all(|turn| turn.accounting == "measured")
        && baseline
            .iter()
            .map(Turn::context)
            .eq(current.iter().map(Turn::context))
        && baseline
            .iter()
            .map(|turn| turn.output)
            .eq(current.iter().map(|turn| turn.output));
    let is_model = |turn: &Turn, model: Option<&str>| {
        model.is_none_or(|model| {
            turn.model == model
                || turn
                    .model
                    .split_once('/')
                    .is_some_and(|(_, bare)| bare == model)
        })
    };
    let switched = current
        .iter()
        .any(|turn| turn.decision == "switch" && is_model(turn, options.cold_tier_model));
    let baseline_matches = baseline
        .iter()
        .all(|turn| is_model(turn, options.warm_model.or(options.model)));
    (
        observed(
            comparable,
            baseline_matches && switched && routed_cost < baseline_cost,
        ),
        json!({"baseline_cost_usd": baseline_cost, "current_cost_usd": routed_cost, "matched_workload": comparable, "route_switch": switched}),
    )
}

pub(super) fn capture(turns: &[Turn], spec: Option<&super::types::CaptureSpec>) -> Value {
    let Some(spec) = spec else {
        return json!(turns.len());
    };
    json!(turns.iter().map(|turn| {
        let mut data = json!({"session": turn.session, "model": turn.model, "accounting_status": turn.accounting});
        if spec.record_tokens {
            data["tokens"] = json!({"input": turn.input, "cache_read": turn.cache_read, "cache_create": turn.cache_create, "output": turn.output});
        }
        if spec.record_pause { data["pause_seconds"] = json!(turn.pause); }
        if spec.record_prediction { data["prediction"] = json!(turn.prediction); }
        data
    }).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_criterion_requires_repeated_nonfragile_turns() {
        let scenario = super::super::scenarios::claude_code_session::build();
        let store = SqliteStore::in_memory().unwrap();
        let options = RunOptions::default();
        let mut scope = Scope::new(&scenario, &options).unwrap();
        scope.project = Some("project".into());
        let turn = Turn {
            id: 1,
            session: "project:claude-code:test".into(),
            project: "project".into(),
            agent: "claude-code".into(),
            model: "anthropic/claude".into(),
            pause: None,
            input: 20,
            cache_read: 0,
            cache_create: 0,
            output: 5,
            cost: 0.0,
            decision: "pass_through".into(),
            prediction: "first_turn".into(),
            accounting: "measured".into(),
            compacted: false,
            fragile: false,
        };
        let stability = |turns| {
            let checks = evaluate(&scenario, &options, &scope, &[turns], &store, 0).unwrap();
            checks
                .into_iter()
                .find(|check| check.key == "session_stable")
                .unwrap()
                .status
        };
        assert_eq!(stability(vec![turn.clone()]), "unverified");
        let mut next = turn.clone();
        next.id = 2;
        assert_eq!(stability(vec![turn.clone(), next.clone()]), "passed");
        next.fragile = true;
        assert_eq!(stability(vec![turn, next]), "failed");
    }
}
