mod common;

use common::TestServer;
use ember::agents::configure::configure_agent;
use ember::config::Config;
use ember::providers::anthropic::AnthropicProvider;
use ember::providers::usage::Usage;
use ember::proxy::sse;
use ember::session::key::project_hash;
use ember::session::state::SessionSnapshot;
use ember::util::now_unix_ms;
use futures::stream;
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn test_combined_header_and_case_insensitive_headers() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .insert_header("x-ratelimit-remaining-requests", "42")
                .insert_header("retry-after", "12")
                .set_body_string(include_str!("fixtures/anthropic_non_stream.json")),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    let srv = TestServer::start_in_memory(cfg).await;

    // Combined header format
    let r = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header(
            "X-EMBER-CONFIG",
            "project=/tmp/combined-proj;agent=claude-code;session=comb-1",
        )
        .json(
            &json!({"model": "claude-sonnet-4-5", "messages": [{"role": "user", "content": "hi"}]}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let expected_hash = project_hash("/tmp/combined-proj");
    assert_eq!(r.headers()["x-ember-project-hash"], expected_hash.as_str());
    assert_eq!(
        r.headers()["x-ember-session"],
        format!("{expected_hash}:claude-code:comb-1").as_str()
    );
    // Rate-limit headers forwarded verbatim
    assert_eq!(r.headers()["x-ratelimit-remaining-requests"], "42");
    assert_eq!(r.headers()["retry-after"], "12");
}

#[tokio::test]
async fn test_sse_split_across_tcp_chunks() {
    let fixture = include_str!("fixtures/anthropic_split_sse.txt");
    let raw = fixture.as_bytes();
    // Simulate tiny 17-byte TCP chunks splitting right inside JSON/usage fields.
    let chunks: Vec<reqwest::Result<axum::body::Bytes>> = raw
        .chunks(17)
        .map(|c| Ok(axum::body::Bytes::copy_from_slice(c)))
        .collect();
    let provider = AnthropicProvider::new("http://127.0.0.1".into());
    let mut forwarded = Vec::new();
    let usage = sse::forward_sse(
        stream::iter(chunks),
        move |b| {
            forwarded.extend_from_slice(&b);
            Ok(())
        },
        &provider,
    )
    .await;
    assert_eq!(
        usage,
        Usage {
            input_tokens: 843,
            cache_read_tokens: 12_400,
            cache_create_tokens: 0,
            output_tokens: 127,
        }
    );
}

#[tokio::test]
async fn test_restart_preserves_pause_duration_approx_300s() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(include_str!("fixtures/anthropic_non_stream.json")),
        )
        .mount(&mock)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("daemon.db");
    let cfg_path = dir.path().join("default-config.toml");
    let store = ember::session::store::SqliteStore::new(&db_path).unwrap();
    let proj_path = "/tmp/restart-proj";
    let ph = project_hash(proj_path);
    let sid = format!("{ph}:claude-code:rs-1");
    let five_min_ago_ms = now_unix_ms() - 300_000;

    store
        .upsert_project(&ph, Path::new(proj_path), Some("restart"), five_min_ago_ms)
        .unwrap();
    store
        .insert_session(&SessionSnapshot {
            id: sid.clone(),
            project_hash: ph.clone(),
            agent: "claude-code".into(),
            conversation_id: "rs-1".into(),
            created_at: five_min_ago_ms,
            last_turn_at: five_min_ago_ms,
            last_model: Some("anthropic/claude-sonnet-4-5".into()),
            last_provider: Some("anthropic".into()),
            context_tokens: 50_000,
            turn_count: 2,
            total_cost_usd: 0.5,
            cold_miss_usd: 0.1,
            warm_model: None,
            warm_until_unix: None,
            status: "active".into(),
        })
        .unwrap();
    drop(store);

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    let srv = TestServer::start(cfg, cfg_path, db_path).await;

    let cached = srv.state.cache.get_by_storage_id(&sid).unwrap();
    let approx_elapsed = cached.last_turn_instant().elapsed().as_secs_f64();
    assert!(
        (295.0..=305.0).contains(&approx_elapsed),
        "expected ~300s elapsed, got {approx_elapsed}"
    );

    let r = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", proj_path)
        .header("x-ember-agent", "claude-code")
        .header("x-ember-session", "rs-1")
        .json(&json!({"model": "claude-sonnet-4-5", "messages": [{"role": "user", "content": "after restart"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    tokio::time::sleep(Duration::from_millis(80)).await;

    let turns = srv.state.store.query_session_turns(&sid, 5).unwrap();
    assert_eq!(turns.len(), 1);
    let pause = turns[0].pause_seconds.unwrap();
    assert!(
        (295.0..=305.0).contains(&pause),
        "expected pause_seconds ~300s, got {pause}"
    );
}

#[test]
fn test_codex_merge_preserves_user_settings_and_unrecognized_fallback() {
    let proj = tempfile::tempdir().unwrap();
    let codex_dir = proj.path().join(".codex");
    std::fs::create_dir_all(&codex_dir).unwrap();
    let codex_cfg = codex_dir.join("config.toml");
    std::fs::write(
        &codex_cfg,
        "model = \"o3\"\ntimeout = 60\n\n[headers]\nX-Custom = \"keep-me\"\n",
    )
    .unwrap();

    let rep = configure_agent("codex-cli", proj.path(), "http://127.0.0.1:8080", false).unwrap();
    assert_eq!(rep.action, "updated");
    let content = std::fs::read_to_string(&codex_cfg).unwrap();
    assert!(content.contains("model = \"o3\""));
    assert!(content.contains("timeout = 60"));
    assert!(content.contains("X-Custom = \"keep-me\""));
    assert!(content.contains("X-Ember-Agent = \"codex-cli\""));

    // Unrecognized schema falls back to sibling .ember.toml without overwriting user file.
    let bad_proj = tempfile::tempdir().unwrap();
    let bad_dir = bad_proj.path().join(".codex");
    std::fs::create_dir_all(&bad_dir).unwrap();
    let bad_cfg = bad_dir.join("config.toml");
    std::fs::write(&bad_cfg, "headers = \"not-a-table\"\n").unwrap();

    let fb = configure_agent("codex-cli", bad_proj.path(), "http://127.0.0.1:8080", false).unwrap();
    assert!(fb.path.unwrap().ends_with(".ember.toml"));
    assert!(fb.reason.contains("include = [\".ember.toml\"]"));
    assert_eq!(
        std::fs::read_to_string(&bad_cfg).unwrap(),
        "headers = \"not-a-table\"\n"
    );
}

#[tokio::test]
async fn test_mgmt_status_endpoint_and_fragile_tracking() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(include_str!("fixtures/anthropic_non_stream.json")),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    let srv = TestServer::start_in_memory(cfg).await;

    // Request with NO session header triggers fragile body derivation
    let r = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/fragile-proj")
        .json(&json!({"model": "claude-sonnet-4-5", "messages": [{"role": "user", "content": "no session header"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    tokio::time::sleep(Duration::from_millis(80)).await;

    let status_resp = srv
        .client
        .get(format!("{}/_ember/status", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(status_resp.status(), 200);
    let body: serde_json::Value = status_resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["traffic_1h"]["turns"], 1);
    assert_eq!(body["traffic_1h"]["fragile_derivation_turns"], 1);
    assert!(!body["active_sessions"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn test_real_hermes_openai_sse_fixture() {
    let fixture = include_str!("fixtures/real/hermes_solar_mini_2026_12_26.sse");
    let provider = ember::providers::openai::OpenAiProvider::new(
        "https://inference-api.nousresearch.com/v1".into(),
    );
    let chunks: Vec<reqwest::Result<axum::body::Bytes>> =
        vec![Ok(axum::body::Bytes::from_static(fixture.as_bytes()))];
    let usage = sse::forward_sse(stream::iter(chunks), |_| Ok(()), &provider).await;
    assert_eq!(
        usage,
        Usage {
            input_tokens: 33_163,
            cache_read_tokens: 256,
            cache_create_tokens: 0,
            output_tokens: 2,
        }
    );
}
