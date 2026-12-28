use ember::cli::savings::{capture_snapshot, compute_diff, format_savings_report};
use ember::cli::validation::{
    compare_totals, export_run_markdown, format_comparison, load_custom_scenario, scenarios,
    types::{StepObservation, ValidationRun},
    ConsoleTotals,
};
use ember::session::state::{SessionSnapshot, TurnRecord};
use ember::session::store::{ProviderTotals, SqliteStore};
use std::path::Path;

#[test]
fn test_all_seven_validation_scenarios_and_export() {
    let all = scenarios::all();
    assert_eq!(all.len(), 7);
    let ids: Vec<&str> = all.iter().map(|s| s.id.as_str()).collect();
    for expected in [
        "anthropic-cache-ttl",
        "gemini-cache-ttl",
        "claude-code-session",
        "gemini-cli-session",
        "cross-project-isolation",
        "compaction-trigger",
        "keepalive-anthropic",
    ] {
        assert!(ids.contains(&expected), "missing scenario {expected}");
    }

    // Custom TOML scenario loading
    let dir = tempfile::tempdir().unwrap();
    let custom_path = dir.path().join("custom.toml");
    std::fs::write(
        &custom_path,
        r#"
id = "custom-check"
name = "Custom Check"
description = "Test custom scenario"
provider = "openai"
estimated_minutes = 2
prerequisites = ["ember running"]

[[steps]]
title = "Step 1"
instruction = "Send hello"
[steps.wait_for]
type = "wait_for_turn"
count = 1

[[success_criteria]]
description = "One turn seen"
check_key = "turn_seen"
"#,
    )
    .unwrap();
    let custom = load_custom_scenario(&custom_path).unwrap();
    assert_eq!(custom.id, "custom-check");
    assert_eq!(custom.steps.len(), 1);

    // Markdown export
    let run = ValidationRun {
        run_id: "run_test_001".into(),
        scenario_id: "gemini-cache-ttl".into(),
        provider: Some("gemini".into()),
        started_at_ms: 1_700_000_000_000,
        completed_at_ms: Some(1_700_000_060_000),
        status: "pass".into(),
        summary: "Completed 5/5 steps.".into(),
        observations: vec![StepObservation {
            step_index: 1,
            title: "Turn 1".into(),
            status: "passed".into(),
            notes: "ok".into(),
            timestamp_ms: 1_700_000_001_000,
        }],
        details: serde_json::json!({}),
    };
    let md = export_run_markdown(&run);
    assert!(md.contains("run_test_001"));
    assert!(md.contains("gemini-cache-ttl"));
    assert!(md.contains("| 1 | Turn 1 | passed | ok |"));
}

#[test]
fn test_cost_cross_check_math_and_formatting() {
    let ember = ProviderTotals {
        provider: "anthropic".into(),
        turns: 10,
        unaccounted_turns: 0,
        input_tokens: 124_891,
        cache_read_tokens: 1_243_812,
        cache_create_tokens: 48_200,
        output_tokens: 89_142,
        total_usd: 14.83,
        cold_miss_usd: 4.10,
    };
    let console = ConsoleTotals {
        input_tokens: 124_890,
        cache_read_tokens: 1_243_810,
        cache_create_tokens: 48_200,
        output_tokens: 89_142,
        total_usd: Some(14.83),
    };
    let cmp = compare_totals("anthropic", ember.clone(), console);
    assert_eq!(cmp.status, "pass");
    assert_eq!(cmp.delta_input, 1);
    assert_eq!(cmp.delta_cache_read, 2);
    let formatted = format_comparison(&cmp);
    assert!(formatted.contains("PASS"));
    assert!(formatted.contains("124891"));

    let bad = ConsoleTotals {
        input_tokens: 100_000,
        cache_read_tokens: 1_243_810,
        cache_create_tokens: 48_200,
        output_tokens: 89_142,
        total_usd: Some(12.00),
    };
    assert_eq!(compare_totals("anthropic", ember, bad).status, "diff");
}

#[test]
fn test_savings_snapshot_and_report_diff() {
    let store = SqliteStore::in_memory().unwrap();
    let t0 = 1_700_000_000_000i64;
    let ph = "aaaaaaaaaaaaaaaa";
    store
        .upsert_project(ph, Path::new("/tmp/sav"), Some("sav"), t0)
        .unwrap();
    store
        .insert_session(&SessionSnapshot {
            id: format!("{ph}:default:s1"),
            project_hash: ph.into(),
            agent: "default".into(),
            conversation_id: "s1".into(),
            created_at: t0,
            last_turn_at: t0,
            last_model: Some("gemini/helium".into()),
            last_provider: Some("gemini".into()),
            context_tokens: 50_000,
            turn_count: 2,
            total_cost_usd: 3.0,
            cold_miss_usd: 1.8,
            warm_model: None,
            warm_until_unix: None,
            status: "active".into(),
        })
        .unwrap();

    // Baseline window turns (no routing)
    store
        .insert_turns_batch(vec![
            TurnRecord {
                session_id: format!("{ph}:default:s1"),
                project_hash: ph.into(),
                agent: "default".into(),
                ts: t0 - 1000,
                model_requested: "gemini/helium".into(),
                model_used: "gemini/helium".into(),
                provider: "gemini".into(),
                pause_seconds: Some(180.0),
                input_tokens: 50_000,
                cache_read_tokens: 0,
                cache_create_tokens: 0,
                output_tokens: 100,
                cost_usd: 2.0,
                cold_miss_usd: 1.5,
                route_decision: "pass_through".into(),
                cache_prediction: "cold".into(),
                compacted: false,
                derived_from_body: false,
                accounting_status: ember::session::state::AccountingStatus::Measured,
                response_cache_hit: false,
                latency_ms: None,
            },
            TurnRecord {
                session_id: format!("{ph}:default:s1"),
                project_hash: ph.into(),
                agent: "default".into(),
                ts: t0 - 500,
                model_requested: "gemini/helium".into(),
                model_used: "gemini/helium".into(),
                provider: "gemini".into(),
                pause_seconds: Some(30.0),
                input_tokens: 1000,
                cache_read_tokens: 49_000,
                cache_create_tokens: 0,
                output_tokens: 100,
                cost_usd: 1.0,
                cold_miss_usd: 0.3,
                route_decision: "stay".into(),
                cache_prediction: "warm".into(),
                compacted: false,
                derived_from_body: false,
                accounting_status: ember::session::state::AccountingStatus::Measured,
                response_cache_hit: false,
                latency_ms: None,
            },
        ])
        .unwrap();

    let baseline = capture_snapshot(&store, "before-routing", Some(ph), "1h", 3600, t0).unwrap();
    assert_eq!(baseline.turns, 2);
    assert!((baseline.total_usd - 3.0).abs() < 1e-6);

    // Current window turns (routing switched cold turn)
    let t1 = t0 + 7_200_000;
    store
        .insert_turns_batch(vec![
            TurnRecord {
                session_id: format!("{ph}:default:s1"),
                project_hash: ph.into(),
                agent: "default".into(),
                ts: t1 - 1000,
                model_requested: "gemini/helium".into(),
                model_used: "gemini/hydrogen".into(),
                provider: "gemini".into(),
                pause_seconds: Some(180.0),
                input_tokens: 50_000,
                cache_read_tokens: 0,
                cache_create_tokens: 0,
                output_tokens: 100,
                cost_usd: 1.1,
                cold_miss_usd: 0.7,
                route_decision: "switch".into(),
                cache_prediction: "cold".into(),
                compacted: false,
                derived_from_body: false,
                accounting_status: ember::session::state::AccountingStatus::Measured,
                response_cache_hit: false,
                latency_ms: None,
            },
            TurnRecord {
                session_id: format!("{ph}:default:s1"),
                project_hash: ph.into(),
                agent: "default".into(),
                ts: t1 - 500,
                model_requested: "gemini/helium".into(),
                model_used: "gemini/helium".into(),
                provider: "gemini".into(),
                pause_seconds: Some(30.0),
                input_tokens: 1000,
                cache_read_tokens: 49_000,
                cache_create_tokens: 0,
                output_tokens: 100,
                cost_usd: 1.0,
                cold_miss_usd: 0.3,
                route_decision: "stay".into(),
                cache_prediction: "warm".into(),
                compacted: false,
                derived_from_body: false,
                accounting_status: ember::session::state::AccountingStatus::Measured,
                response_cache_hit: false,
                latency_ms: None,
            },
        ])
        .unwrap();

    let current = capture_snapshot(&store, "after-routing", Some(ph), "1h", 3600, t1).unwrap();
    assert_eq!(current.routes.switch_count, 1);
    let sid = format!("{ph}:default:s1");
    let mut other_session = store.load_session(&sid).unwrap().unwrap();
    other_session.id = "other:unrelated:session".into();
    other_session.agent = "unrelated".into();
    other_session.project_hash = "other".into();
    store
        .upsert_project("other", Path::new("/tmp/other-savings"), None, t1)
        .unwrap();
    store.insert_session(&other_session).unwrap();
    let mut other_turn = store.query_session_turns(&sid, 1).unwrap().remove(0);
    other_turn.session_id = other_session.id;
    other_turn.agent = "unrelated".into();
    other_turn.provider = "unrelated".into();
    other_turn.project_hash = "other".into();
    store.insert_turns_batch(vec![other_turn]).unwrap();

    let scoped = capture_snapshot(&store, "scoped", Some(ph), "1h", 3600, t1).unwrap();
    let global = capture_snapshot(&store, "global", None, "1h", 3600, t1).unwrap();
    assert_eq!(scoped.turns, current.turns);
    assert_eq!(scoped.by_agent, current.by_agent);
    assert!(scoped
        .by_provider
        .iter()
        .all(|provider| provider.provider != "unrelated"));
    assert_eq!(global.turns, scoped.turns + 1);
    assert!(compute_diff(&global, &scoped).is_err());
    let shorter = capture_snapshot(&store, "shorter", Some(ph), "30m", 1800, t1).unwrap();
    assert!(compute_diff(&scoped, &shorter).is_err());

    let diff = compute_diff(&baseline, &current).unwrap();
    assert!((diff.total_usd_delta - (-0.9)).abs() < 1e-6);
    assert!(diff.est_savings_per_1000_turns.unwrap() > 0.0);

    let report = format_savings_report(&baseline, &current, &diff);
    assert!(report.contains("Savings Report"));
    assert!(report.contains("switch:"));
}

#[test]
fn test_packaging_artifacts_exist() {
    for rel in [
        "packaging/homebrew/Formula/ember.rb",
        "Dockerfile",
        "install.sh",
        ".github/workflows/release.yml",
        "docs/case-study.md",
        "docs/savings.md",
        "docs/agents.md",
    ] {
        assert!(Path::new(rel).exists(), "missing artifact {rel}");
    }
}

#[test]
fn test_builtin_manifests_and_manifest_merge_with_backup() {
    use ember::agents::manifest::{
        apply_manifest, load_all_manifests, manifest_from_template, AgentManifest,
    };
    let all = load_all_manifests();
    assert!(
        all.len() >= 11,
        "expected >=11 built-in manifests, got {}",
        all.len()
    );
    let names: Vec<&str> = all.iter().map(|m| m.agent.name.as_str()).collect();
    for expected in [
        "claude-code",
        "codex-cli",
        "gemini-cli",
        "opencode",
        "aider",
        "continue",
        "cline",
        "cursor",
        "windsurf",
        "hermes",
        "kilo",
    ] {
        assert!(names.contains(&expected), "missing manifest {expected}");
    }

    let proj = tempfile::tempdir().unwrap();
    let cfg_dir = proj.path().join(".mytool");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let cfg_file = cfg_dir.join("config.json");
    std::fs::write(&cfg_file, r#"{"keep":"yes","api":{"timeout":30}}"#).unwrap();

    let toml_text = manifest_from_template(
        "mytool",
        "custom-json",
        ".mytool/config.json",
        "api.base_url",
    )
    .unwrap();
    let m: AgentManifest = toml::from_str(&toml_text).unwrap();
    let rep = apply_manifest(&m, proj.path(), "http://127.0.0.1:8080", "sess-42", false).unwrap();
    assert_eq!(rep.action, "updated");
    assert!(rep.backup.unwrap().exists());

    let updated: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_file).unwrap()).unwrap();
    assert_eq!(updated["keep"], "yes");
    assert_eq!(updated["api"]["timeout"], 30);
    assert_eq!(updated["api"]["base_url"], "http://127.0.0.1:8080");
    assert_eq!(updated["headers"]["X-Ember-Agent"], "mytool");
    assert_eq!(updated["headers"]["X-Ember-Session"], "sess-42");
}

#[test]
fn test_empirical_ttl_and_unverifiable_provider() {
    use ember::cli::validation::{compute_empirical_ttl, console_url_for};
    let samples = vec![(30, 99.6), (60, 99.6), (90, 99.6), (150, 0.0), (240, 0.0)];
    assert_eq!(compute_empirical_ttl(&samples), Some((90, Some(150))));
    assert!(console_url_for("anthropic").is_some());
    assert!(console_url_for("gemini").is_some());
    assert!(console_url_for("openai").is_some());
    assert!(console_url_for("my-custom-vllm").is_none());
}

#[tokio::test]
async fn test_custom_provider_registry_routing() {
    use ember::config::{Config, ConfigStore};
    use ember::keepalive::KeepaliveRegistry;
    use ember::proxy::handlers::AppState;
    use ember::session::cache::SessionCache;
    use ember::session::store::SqliteStore;
    use ember::session::write_behind::WriteBehind;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(include_str!("fixtures/openai_non_stream.json")),
        )
        .mount(&mock)
        .await;

    let toml_cfg = format!(
        r#"
[providers."my-groq"]
type = "openai-compatible"
base_url = "{}/v1"
"#,
        mock.uri()
    );
    let cfg = Config::from_toml_str(&toml_cfg).unwrap();
    assert!(cfg.providers.get("my-groq").is_some());

    let store = SqliteStore::in_memory().unwrap();
    let config_store = Arc::new(ConfigStore::new(cfg, PathBuf::from("/tmp/none-reg.toml")));
    let cache = SessionCache::new(1024, Duration::from_secs(3600));
    let (wb, _wb_h) = WriteBehind::spawn(store.clone(), false);
    let client = reqwest::Client::builder().build().unwrap();
    let state = AppState {
        config: config_store,
        cache,
        store,
        write_behind: wb,
        keepalive: KeepaliveRegistry::new(),
        gemini_cache: ember::providers::gemini::GeminiCacheRegistry::new(),
        warmth: ember::warmth::PrefixWarmthTracker::new(),
        predictor: ember::prediction::PausePredictor::new(),
        subagents: ember::subagent::SubagentTracker::new(),
        client: client.clone(),
        started_at: Instant::now(),
    };
    let app = ember::proxy::build(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    let resp = client
        .post(format!("http://{addr}/v1/chat/completions"))
        .header("x-ember-provider", "my-groq")
        .header("x-ember-project", "/tmp/reg-test")
        .header("x-ember-session", "reg-1")
        .json(&serde_json::json!({
            "model": "llama-3.3-70b",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[cfg(unix)]
#[test]
fn test_wrap_sets_env_vars_and_propagates_exit_code() {
    use std::os::unix::fs::PermissionsExt;
    let bin = env!("CARGO_BIN_EXE_ember");
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("mock-agent.sh");
    std::fs::write(
        &script,
        "#!/bin/sh\necho \"ANTHROPIC_BASE_URL=$ANTHROPIC_BASE_URL\"\necho \"EMBER_PROJECT=$EMBER_PROJECT\"\necho \"EMBER_AGENT=$EMBER_AGENT\"\necho \"EMBER_SESSION=$EMBER_SESSION\"\nexit 42\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let out = std::process::Command::new(bin)
        .args(["wrap", script.to_str().unwrap()])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("ANTHROPIC_BASE_URL=http://"));
    assert!(stdout.contains("EMBER_PROJECT="));
    assert!(stdout.contains("EMBER_AGENT=mock-agent.sh"));
    assert!(stdout.contains("EMBER_SESSION="));
    assert_eq!(out.status.code(), Some(42));
}

#[cfg(unix)]
#[tokio::test]
async fn wrap_relays_identity_headers_to_the_daemon() {
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let daemon = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
        .expect(2)
        .mount(&daemon)
        .await;
    let project = tempfile::tempdir().unwrap();
    let script = project.path().join("request.sh");
    std::fs::write(&script, "#!/bin/sh\nset -e\nfor attempt in 1 2; do curl -fsS -H 'content-type: application/json' -d '{}' \"$ANTHROPIC_BASE_URL/v1/messages\"; done\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = tokio::process::Command::new(env!("CARGO_BIN_EXE_ember"))
        .arg("wrap")
        .arg(&script)
        .env("EMBER_WRAP_BIND", daemon.address().to_string())
        .env_remove("EMBER_PROXY_TOKEN")
        .current_dir(project.path())
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let requests = daemon.received_requests().await.unwrap();
    assert_eq!(requests[0].headers["x-ember-agent"], "request.sh");
    assert_eq!(
        requests[0].headers["x-ember-project"],
        project.path().canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(
        requests[0].headers["x-ember-session"],
        requests[1].headers["x-ember-session"]
    );
}
