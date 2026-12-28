mod common;

use common::TestServer;
use ember::config::Config;
use ember::session::key::project_hash;
use ember::util::now_unix_nanos;
use serde_json::json;
use std::time::Duration;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn test_healthz_and_mgmt_health() {
    let srv = TestServer::start_in_memory(Config::default()).await;
    let r = srv
        .client
        .get(format!("{}/healthz", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let body: serde_json::Value = r.json().await.unwrap();
    assert_eq!(body["status"], "ok");

    let r2 = srv
        .client
        .get(format!("{}/_ember/health", srv.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);
    let body2: serde_json::Value = r2.json().await.unwrap();
    assert_eq!(body2["status"], "ok");
    assert!(body2["uptime_ms"].is_u64());
}

#[tokio::test]
async fn test_anthropic_non_stream_and_cold_routing_and_cost() {
    let mock = MockServer::start().await;
    let fixture = include_str!("fixtures/anthropic_non_stream.json");
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(fixture),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    cfg.cache_ttl
        .models
        .insert("anthropic/claude-sonnet-4-5".into(), "120s".into());
    cfg.routing.cache_aware.warm_alternatives = vec![
        "gemini/hydrogen".into(),
        "anthropic/claude-haiku-test".into(),
    ];
    cfg.pricing.insert(
        "anthropic/claude-haiku-test".into(),
        cfg.pricing["anthropic/claude-sonnet-4-5"].clone(),
    );

    let srv = TestServer::start_in_memory(cfg).await;
    let proj = tempfile::tempdir().unwrap();
    let proj_str = proj.path().to_string_lossy().to_string();
    let proj_hash = project_hash(&proj_str);

    // Turn 1: first_turn -> pass_through
    let req_body = json!({
        "model": "anthropic/claude-sonnet-4-5",
        "messages": [{"role": "user", "content": "Hello Ember"}]
    });
    let r1 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", &proj_str)
        .header("x-ember-agent", "claude-code")
        .header("x-ember-session", "sess-1")
        .json(&req_body)
        .send()
        .await
        .unwrap();

    assert_eq!(r1.status(), 200);
    assert_eq!(r1.headers()["x-ember-prediction"], "first_turn");
    assert_eq!(r1.headers()["x-ember-route-decision"], "pass_through");
    assert_eq!(r1.headers()["x-ember-model"], "anthropic/claude-sonnet-4-5");
    let session_id = r1.headers()["x-ember-session"]
        .to_str()
        .unwrap()
        .to_string();

    // Simulate a 3-minute pause on both session and project prefix warmth tracker
    let cached = srv.state.cache.get_by_storage_id(&session_id).unwrap();
    cached.set_last_turn_at_nanos(now_unix_nanos() - Duration::from_secs(180).as_nanos() as u64);
    srv.state
        .warmth
        .sweep_expired(ember::util::now_unix_ms() + 180_000);

    // Turn 2: cold -> switches to anthropic/claude-haiku-test
    let r2 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", &proj_str)
        .header("x-ember-agent", "claude-code")
        .header("x-ember-session", "sess-1")
        .json(&req_body)
        .send()
        .await
        .unwrap();

    assert_eq!(r2.status(), 200);
    assert_eq!(r2.headers()["x-ember-prediction"], "cold");
    assert_eq!(r2.headers()["x-ember-route-decision"], "switch");
    assert_eq!(r2.headers()["x-ember-model"], "anthropic/claude-haiku-test");

    // Allow durable spawn_blocking writes to settle
    tokio::time::sleep(Duration::from_millis(150)).await;

    // Verify management cost endpoint
    let cost_resp = srv
        .client
        .get(format!(
            "{}/_ember/projects/{proj_hash}/sessions/{session_id}/cost",
            srv.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(cost_resp.status(), 200);
    let cost_json: serde_json::Value = cost_resp.json().await.unwrap();
    assert_eq!(cost_json["turn_count"], 2);
    assert!(cost_json["total_usd"].as_f64().unwrap() > 0.0);
    assert!(cost_json["cold_miss_usd"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn test_anthropic_streaming_sse_usage_extraction() {
    let mock = MockServer::start().await;
    let sse_fixture = include_str!("fixtures/anthropic_sse.txt");
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(sse_fixture),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    let srv = TestServer::start_in_memory(cfg).await;

    let r = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/sse-test")
        .header("x-ember-session", "sse-1")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "stream": true,
            "messages": [{"role": "user", "content": "Say hi"}]
        }))
        .send()
        .await
        .unwrap();

    assert_eq!(r.status(), 200);
    let session_id = r.headers()["x-ember-session"].to_str().unwrap().to_string();
    let text = r.text().await.unwrap();
    assert!(text.contains("Hello"));
    assert!(text.contains("world!"));

    tokio::time::sleep(Duration::from_millis(80)).await;
    let last = srv
        .client
        .get(format!(
            "{}/_ember/sessions/{session_id}/last-turn",
            srv.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(last.status(), 200);
    let last_json: serde_json::Value = last.json().await.unwrap();
    assert_eq!(last_json["turn_count"], 1);
    assert_eq!(last_json["context_tokens"], 61200);
    assert!(last_json["cost_usd"].as_f64().unwrap() > 0.0);
}

#[tokio::test]
async fn test_openai_and_gemini_endpoints() {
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

    Mock::given(method("POST"))
        .and(path("/v1beta/models/helium:generateContent"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(include_str!("fixtures/gemini_response.json")),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.openai.base_url = format!("{}/v1", mock.uri());
    cfg.providers.gemini.base_url = mock.uri();
    let srv = TestServer::start_in_memory(cfg).await;

    let r_oa = srv
        .client
        .post(format!("{}/v1/chat/completions", srv.base_url))
        .header("x-ember-project", "/tmp/multi-prov")
        .header("x-ember-session", "oa-1")
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "Hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_oa.status(), 200);
    assert!(r_oa.headers().contains_key("x-ember-cost-usd"));

    let r_gm = srv
        .client
        .post(format!(
            "{}/v1beta/models/helium:generateContent",
            srv.base_url
        ))
        .header("x-ember-project", "/tmp/multi-prov")
        .header("x-ember-session", "gm-1")
        .json(&json!({
            "contents": [{"role": "user", "parts": [{"text": "Hi Gemini"}]}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_gm.status(), 200);
    assert!(r_gm.headers().contains_key("x-ember-cost-usd"));
}

#[tokio::test]
async fn test_multi_project_isolation_and_persistence() {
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
    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();

    let srv1 = TestServer::start(cfg.clone(), cfg_path.clone(), db_path.clone()).await;

    let r_a = srv1
        .client
        .post(format!("{}/v1/messages", srv1.base_url))
        .header("x-ember-project", "/tmp/proj-alpha")
        .header("x-ember-session", "same-id")
        .json(
            &json!({"model": "claude-sonnet-4-5", "messages": [{"role": "user", "content": "a"}]}),
        )
        .send()
        .await
        .unwrap();
    let r_b = srv1
        .client
        .post(format!("{}/v1/messages", srv1.base_url))
        .header("x-ember-project", "/tmp/proj-beta")
        .header("x-ember-session", "same-id")
        .json(
            &json!({"model": "claude-sonnet-4-5", "messages": [{"role": "user", "content": "b"}]}),
        )
        .send()
        .await
        .unwrap();

    let sid_a = r_a.headers()["x-ember-session"]
        .to_str()
        .unwrap()
        .to_string();
    let sid_b = r_b.headers()["x-ember-session"]
        .to_str()
        .unwrap()
        .to_string();
    assert_ne!(sid_a, sid_b);

    tokio::time::sleep(Duration::from_millis(80)).await;
    drop(srv1);

    // Restart server on the same SQLite DB and confirm session preloads.
    let srv2 = TestServer::start(cfg, cfg_path, db_path).await;
    assert!(srv2.state.cache.get_by_storage_id(&sid_a).is_some());
    assert!(srv2.state.cache.get_by_storage_id(&sid_b).is_some());
}

#[tokio::test]
async fn test_compaction_trigger_and_bypass() {
    let mock = MockServer::start().await;
    // Main call returns normal anthropic JSON
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(wiremock::matchers::body_partial_json(
            json!({"model": "claude-sonnet-4-5"}),
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(include_str!("fixtures/anthropic_non_stream.json")),
        )
        .mount(&mock)
        .await;

    // Summarize through the same approved Anthropic upstream.
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(wiremock::matchers::body_partial_json(json!({"model": "claude-haiku-test"})))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(json!({
                    "content": [{"type": "text", "text": "## Decisions\nKeep router.rs pure. file: src/router.rs"}],
                    "usage": {"input_tokens": 5000, "output_tokens": 120}
                }).to_string()),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    cfg.providers.gemini.base_url = mock.uri();
    cfg.compaction.enabled = true;
    cfg.compaction.trigger_tokens = 1000;
    cfg.compaction.target_tokens = 200;
    cfg.compaction.preserve_tokens = 100;
    cfg.compaction.summary_model = "anthropic/claude-haiku-test".into();

    let srv = TestServer::start_in_memory(cfg).await;
    let big_body = json!({
        "model": "claude-sonnet-4-5",
        "messages": [
            {"role": "user", "content": "x".repeat(3000)},
            {"role": "assistant", "content": "y".repeat(3000)},
            {"role": "user", "content": "z".repeat(400)}
        ]
    });

    // First request establishes session with turn_count >= 3
    let r1 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/compact-test")
        .header("x-ember-session", "c-1")
        .json(&big_body)
        .send()
        .await
        .unwrap();
    let sid = r1.headers()["x-ember-session"]
        .to_str()
        .unwrap()
        .to_string();
    srv.state
        .cache
        .get_by_storage_id(&sid)
        .unwrap()
        .set_turn_count(4);

    // Bypass header skips compaction
    let r_bypass = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/compact-test")
        .header("x-ember-session", "c-1")
        .header("x-ember-no-compact", "true")
        .json(&big_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_bypass.headers()["x-ember-compacted"], "false");

    // Normal request compacts
    let r_compact = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/compact-test")
        .header("x-ember-session", "c-1")
        .json(&big_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_compact.headers()["x-ember-compacted"], "true");
}

#[tokio::test]
async fn test_keepalive_schedule_and_cancel() {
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
    cfg.keepalive.enabled = true;
    cfg.keepalive.window = "120ms".into();
    cfg.keepalive.max_pings = 2;
    cfg.keepalive.min_session_tokens = 10_000;

    let srv = TestServer::start_in_memory(cfg).await;
    let r = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/ka-test")
        .header("x-ember-session", "ka-1")
        .json(&json!({
            "model": "claude-sonnet-4-5",
            "system": "You are helpful",
            "cache_control": {"type": "ephemeral"},
            "messages": [{"role": "user", "content": "Long session"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let sid = r.headers()["x-ember-session"].to_str().unwrap().to_string();

    // Keepalive task should be registered immediately
    assert_eq!(srv.state.keepalive.active().len(), 1);

    // Wait for at least one ping to fire
    tokio::time::sleep(Duration::from_millis(200)).await;
    let ka_rows = srv.state.store.query_session_keepalives(&sid).unwrap();
    assert!(!ka_rows.is_empty());

    // Cancel explicitly
    srv.state.keepalive.cancel(&sid);
    assert!(srv.state.keepalive.active().is_empty());
}

#[tokio::test]
async fn token_authenticated_proxy_uses_registered_project() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "usage": {"input_tokens": 10, "output_tokens": 4}
        })))
        .expect(1)
        .mount(&upstream)
        .await;

    let project = tempfile::tempdir().unwrap();
    let mut cfg = Config::default();
    cfg.server.proxy_token = Some("local-integration-test-token".into());
    cfg.server
        .projects
        .insert("example".into(), project.path().to_owned());
    cfg.providers.anthropic.base_url = upstream.uri();
    let srv = TestServer::start_in_memory(cfg).await;

    let anonymous = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .json(&json!({"model": "claude-sonnet-4-5"}))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status(), 401);

    let response = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-proxy-token", "local-integration-test-token")
        .header("x-ember-project", "example")
        .json(&json!({"model": "claude-sonnet-4-5"}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let hash = ember::session::key::project_hash(project.path().to_str().unwrap());
    assert_eq!(response.headers()["x-ember-project-hash"], hash);
    let requests = upstream.received_requests().await.unwrap();
    assert!(!requests[0].headers.contains_key("x-ember-proxy-token"));
}

#[tokio::test]
async fn rejected_upstream_turn_does_not_advance_session() {
    use wiremock::matchers::body_json;

    let upstream = MockServer::start().await;
    let accepted =
        json!({"model": "claude-sonnet-4-5", "messages": [{"role": "user", "content": "hello"}]});
    let rejected =
        json!({"model": "claude-sonnet-4-5", "messages": [{"role": "user", "content": "invalid"}]});
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_json(accepted.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "usage": {"input_tokens": 10, "output_tokens": 4}
        })))
        .expect(1)
        .mount(&upstream)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(body_json(rejected.clone()))
        .respond_with(
            ResponseTemplate::new(400).set_body_json(json!({"error": {"message": "invalid"}})),
        )
        .expect(1)
        .mount(&upstream)
        .await;
    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = upstream.uri();
    let srv = TestServer::start_in_memory(cfg).await;
    let url = format!("{}/v1/messages", srv.base_url);
    let first = srv
        .client
        .post(&url)
        .header("x-ember-session", "rejected")
        .json(&accepted)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status(), 200);
    let cached = srv
        .state
        .cache
        .get_by_storage_id(first.headers()["x-ember-session"].to_str().unwrap())
        .unwrap();
    let old_timestamp = now_unix_nanos() - Duration::from_secs(301).as_nanos() as u64;
    cached.set_last_turn_at_nanos(old_timestamp);

    let second = srv
        .client
        .post(&url)
        .header("x-ember-session", "rejected")
        .json(&rejected)
        .send()
        .await
        .unwrap();
    assert_eq!(second.status(), 400);
    assert_eq!(second.headers()["x-ember-route-decision"], "pass_through");
    assert_eq!(second.headers()["x-ember-prediction"], "cold");
    assert_eq!(cached.turn_count(), 1);
    assert_eq!(cached.last_turn_at_nanos(), old_timestamp);
}

#[tokio::test]
async fn unfinished_anthropic_stream_reports_a_body_error() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("event: message_start\ndata: {\"message\":{\"usage\":{\"input_tokens\":10}}}\n\n"),
        )
        .expect(1)
        .mount(&upstream)
        .await;
    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = upstream.uri();
    let srv = TestServer::start_in_memory(cfg).await;

    let project = tempfile::tempdir().unwrap();
    let project = project.path().to_str().unwrap();
    let result = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", project)
        .header("x-ember-agent", "test")
        .header("x-ember-session", "unfinished")
        .json(&json!({"model": "claude-sonnet-4-5", "stream": true}))
        .send()
        .await;
    match result {
        Ok(response) => assert!(response.bytes().await.is_err()),
        Err(error) => assert!(error.is_request()),
    }
    let key = ember::session::key::SessionKey::new(&project_hash(project), "test", "unfinished");
    assert_eq!(srv.state.cache.get(&key).unwrap().turn_count(), 0);
}

#[tokio::test]
async fn responses_endpoint_accounts_for_json_and_stream_usage() {
    use wiremock::matchers::body_json;

    let upstream = MockServer::start().await;
    let usage = json!({"input_tokens": 1500, "input_tokens_details": {"cached_tokens": 1024}, "output_tokens": 150});
    for (body, response) in [
        (
            json!({"model": "gpt-4o", "input": "json"}),
            ResponseTemplate::new(200).set_body_json(json!({"usage": usage})),
        ),
        (
            json!({"model": "gpt-4o", "input": "stream", "stream": true}),
            ResponseTemplate::new(200).set_body_raw(
                format!(
                    "event: response.completed\ndata: {}\n\n",
                    json!({"type": "response.completed", "response": {"usage": usage}})
                ),
                "text/event-stream",
            ),
        ),
        (
            json!({"model": "gpt-4o", "input": "missing"}),
            ResponseTemplate::new(200).set_body_json(json!({"usage": null})),
        ),
        (
            json!({"model": "unpriced-model", "input": "unpriced"}),
            ResponseTemplate::new(200).set_body_json(json!({"usage": usage})),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .and(body_json(body))
            .respond_with(response)
            .expect(1)
            .mount(&upstream)
            .await;
    }

    let mut config = Config::default();
    config.providers.openai.base_url = upstream.uri();
    let srv = TestServer::start_in_memory(config).await;
    for (input, model, stream, status) in [
        ("json", "gpt-4o", false, "measured"),
        ("stream", "gpt-4o", true, "measured"),
        ("missing", "gpt-4o", false, "missing_usage"),
        ("unpriced", "unpriced-model", false, "missing_pricing"),
    ] {
        let mut body = json!({"model": model, "input": input});
        if stream {
            body["stream"] = json!(true);
        }
        let response = srv
            .client
            .post(format!("{}/v1/responses", srv.base_url))
            .header("x-ember-session", input)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers().contains_key("x-ember-cost-usd"),
            status == "measured" && !stream
        );
        let session = response.headers()["x-ember-session"]
            .to_str()
            .unwrap()
            .to_owned();
        response.bytes().await.unwrap();
        let last: serde_json::Value = srv
            .client
            .get(format!(
                "{}/_ember/sessions/{session}/last-turn",
                srv.base_url
            ))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(last["accounting_status"], status);
        if status == "measured" {
            assert_eq!(last["context_tokens"], 1500);
            assert!(last["cost_usd"].as_f64().unwrap() > 0.0);
        } else {
            assert!(last["cost_usd"].is_null());
        }
    }
}

#[tokio::test]
async fn concurrent_durable_turns_commit_before_response_and_reject_stale_snapshots() {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "usage": {"input_tokens": 20, "output_tokens": 5}
        })))
        .expect(8)
        .mount(&upstream)
        .await;
    let mut config = Config::default();
    config.providers.anthropic.base_url = upstream.uri();
    let srv = TestServer::start_in_memory(config).await;
    let url = format!("{}/v1/messages", srv.base_url);

    let requests = (0..8).map(|_| {
        srv.client
            .post(&url)
            .header("x-ember-session", "concurrent")
            .json(&json!({"model": "claude-sonnet-4-5"}))
            .send()
    });
    let responses = futures::future::join_all(requests).await;
    let session = responses[0].as_ref().unwrap().headers()["x-ember-session"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(responses
        .into_iter()
        .all(|response| response.unwrap().status() == 200));

    let stored = srv.state.store.load_session(&session).unwrap().unwrap();
    assert_eq!(stored.turn_count, 8);
    assert_eq!(
        srv.state
            .store
            .query_session_turns(&session, 20)
            .unwrap()
            .len(),
        8
    );
    let mut stale = stored.clone();
    stale.turn_count = 2;
    stale.total_cost_usd = 0.0;
    srv.state.store.update_session(&stale).unwrap();
    let saved = srv.state.store.load_session(&session).unwrap().unwrap();
    assert_eq!(saved.turn_count, 8);
    assert_eq!(saved.total_cost_usd, stored.total_cost_usd);
}
