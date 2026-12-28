mod common;

use common::TestServer;
use ember::advisor;
use ember::anomalies::{self, WindowMetrics};
use ember::config::{Config, PrewarmConfig, ResponseCacheConfig, TtlLearningConfig};
use ember::prediction::PausePredictor;
use ember::prewarm;
use ember::response_cache;
use ember::session::key::project_hash;
use ember::session::state::{AccountingStatus, SessionSnapshot, TurnRecord};
use ember::session::store::SqliteStore;
use ember::subagent::{self, SubagentTracker};
use ember::ttl_learning::{self, TtlSample};
use ember::util::now_unix_ms;
use serde_json::json;
use std::path::Path;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ===================== Phase B: Response Cache =====================

#[tokio::test]
async fn phase_b_response_cache_hit_bypass_never_and_isolation() {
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
    cfg.response_cache.enabled = true;
    cfg.response_cache.ttl = "1h".into();
    cfg.response_cache.redact_patterns = vec!["SSN-\\d{3}".into()];
    let srv = TestServer::start_in_memory(cfg).await;

    let cacheable_body = json!({
        "model": "claude-sonnet-4-5",
        "messages": [{"role": "user", "content": "explain how ember caching works"}]
    });

    // 1st call stores
    let r1 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/proj-a")
        .header("x-ember-session", "s1")
        .json(&cacheable_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);
    assert_eq!(r1.headers()["x-ember-response-cache"], "stored");

    // 2nd call hits cache with $0 cost
    let r2 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/proj-a")
        .header("x-ember-session", "s2")
        .json(&cacheable_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);
    assert_eq!(r2.headers()["x-ember-response-cache"], "hit");
    assert_eq!(r2.headers()["x-ember-cost-usd"], "0.000000");

    // Bypass header skips cache
    let r_bypass = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/proj-a")
        .header("x-ember-session", "s3")
        .header("x-ember-response-cache", "bypass")
        .json(&cacheable_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_bypass.headers()["x-ember-response-cache"], "bypass");

    // Cross-project isolation: project B must not hit project A's entry
    let r_proj_b = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/proj-b")
        .header("x-ember-session", "sb1")
        .json(&cacheable_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_proj_b.headers()["x-ember-response-cache"], "stored");

    // never_cache_patterns overrides cacheable_patterns
    let write_body = json!({
        "model": "claude-sonnet-4-5",
        "messages": [{"role": "user", "content": "write a brand new file"}]
    });
    let r_write = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/proj-a")
        .header("x-ember-session", "s4")
        .json(&write_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_write.headers()["x-ember-response-cache"], "miss");

    // Explicit header allow overrides pattern detection
    let r_allow = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/proj-a")
        .header("x-ember-session", "s5")
        .header("x-ember-response-cache", "allow")
        .json(&write_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_allow.headers()["x-ember-response-cache"], "stored");

    // PII redact pattern prevents store even with allow header
    let pii_body = json!({
        "model": "claude-sonnet-4-5",
        "messages": [{"role": "user", "content": "explain SSN-123 record"}]
    });
    let r_pii = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/proj-a")
        .header("x-ember-session", "s6")
        .header("x-ember-response-cache", "allow")
        .json(&pii_body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_pii.headers()["x-ember-response-cache"], "miss");

    // Stats API returns counts
    let hash_a = project_hash("/tmp/proj-a");
    let stats: serde_json::Value = srv
        .client
        .get(format!(
            "{}/_ember/projects/{hash_a}/response-cache/stats",
            srv.base_url
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(stats["entries"].as_i64().unwrap() >= 2);
    assert!(stats["total_hits"].as_i64().unwrap() >= 1);
}

#[tokio::test]
async fn phase_b_streaming_response_cached_collapsed_and_partial_skipped() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(include_str!("fixtures/anthropic_sse.txt")),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    cfg.response_cache.enabled = true;
    let srv = TestServer::start_in_memory(cfg).await;

    let req = json!({
        "model": "claude-sonnet-4-5",
        "stream": true,
        "messages": [{"role": "user", "content": "summarize the architecture"}]
    });

    let r1 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/stream-cache")
        .header("x-ember-session", "sc1")
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.headers()["x-ember-response-cache"], "stored");
    let _ = r1.bytes().await.unwrap();

    // 2nd call hits collapsed streaming response as JSON
    let r2 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/stream-cache")
        .header("x-ember-session", "sc2")
        .json(&req)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r2.headers()["x-ember-response-cache"],
        "hit-streaming-collapsed"
    );
    assert_eq!(r2.headers()["content-type"], "application/json");
    let body2: serde_json::Value = r2.json().await.unwrap();
    assert!(body2["content"].is_array());
}

#[test]
fn phase_b_expiry_and_lru_eviction() {
    let store = SqliteStore::in_memory().unwrap();
    let now = now_unix_ms();

    // Store expired entry -> lookup deletes it
    response_cache::put(
        &store,
        "p1",
        "exp",
        "anthropic",
        "m",
        b"{}",
        false,
        now - 10_000,
        1_000,
        10,
        10_000,
    )
    .unwrap();
    assert!(response_cache::lookup(&store, "p1", "exp", now)
        .unwrap()
        .is_none());

    // Store 3 entries with max_entries = 2 -> oldest evicted
    response_cache::put(
        &store,
        "p1",
        "k1",
        "anthropic",
        "m",
        b"111",
        false,
        now,
        60_000,
        2,
        10_000,
    )
    .unwrap();
    response_cache::put(
        &store,
        "p1",
        "k2",
        "anthropic",
        "m",
        b"222",
        false,
        now + 1,
        60_000,
        2,
        10_000,
    )
    .unwrap();
    // Hit k1 so k2 becomes LRU
    assert!(response_cache::lookup(&store, "p1", "k1", now + 2)
        .unwrap()
        .is_some());
    response_cache::put(
        &store,
        "p1",
        "k3",
        "anthropic",
        "m",
        b"333",
        false,
        now + 3,
        60_000,
        2,
        10_000,
    )
    .unwrap();
    assert!(response_cache::lookup(&store, "p1", "k1", now + 4)
        .unwrap()
        .is_some());
    assert!(response_cache::lookup(&store, "p1", "k2", now + 4)
        .unwrap()
        .is_none());
    assert!(response_cache::lookup(&store, "p1", "k3", now + 4)
        .unwrap()
        .is_some());

    // Test max_size_bytes eviction
    response_cache::put(
        &store,
        "p2",
        "s1",
        "anthropic",
        "m",
        b"aaaa",
        false,
        now,
        60_000,
        10,
        6,
    )
    .unwrap();
    response_cache::put(
        &store,
        "p2",
        "s2",
        "anthropic",
        "m",
        b"bbbb",
        false,
        now + 1,
        60_000,
        10,
        6,
    )
    .unwrap();
    assert!(response_cache::lookup(&store, "p2", "s1", now + 2)
        .unwrap()
        .is_none());
    assert!(response_cache::lookup(&store, "p2", "s2", now + 2)
        .unwrap()
        .is_some());
}

// ===================== Phase C: Prefix Warmth Tracker =====================

#[tokio::test]
async fn phase_c_cross_agent_sharing_and_warm_first_routing() {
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
    cfg.pricing.insert(
        "anthropic/claude-haiku-test".into(),
        cfg.pricing["anthropic/claude-sonnet-4-5"].clone(),
    );
    cfg.routing.cache_aware.warm_alternatives = vec!["anthropic/claude-haiku-test".into()];
    let srv = TestServer::start_in_memory(cfg).await;

    let body = json!({
        "model": "anthropic/claude-sonnet-4-5",
        "system": "Shared system prompt for repo",
        "messages": [
            {"role": "user", "content": "Shared context"},
            {"role": "user", "content": "Agent question"}
        ]
    });

    // Agent A warms prefix on anthropic/claude-sonnet-4-5
    let r1 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/shared-proj")
        .header("x-ember-agent", "claude-code")
        .header("x-ember-session", "a1")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);

    // Agent B (different agent, same project, same prefix) hits warm cache!
    let r2 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/shared-proj")
        .header("x-ember-agent", "aider")
        .header("x-ember-session", "b1")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.headers()["x-ember-route-decision"], "stay");
    assert_eq!(r2.headers()["x-ember-model"], "anthropic/claude-sonnet-4-5");

    // Different project does NOT share warmth
    let r_other = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/other-proj")
        .header("x-ember-agent", "aider")
        .header("x-ember-session", "c1")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r_other.headers()["x-ember-route-decision"], "pass_through");
}

// ===================== Phase D: Auto-Learning TTLs =====================

#[test]
fn phase_d_ttl_learning_and_stale_fallback() {
    let mut samples = Vec::new();
    for _ in 0..10 {
        samples.push(TtlSample {
            pause_seconds: 50.0,
            cache_hit: true,
        });
    }
    for _ in 0..10 {
        samples.push(TtlSample {
            pause_seconds: 150.0,
            cache_hit: false,
        });
    }
    let (ttl, conf, hit_at, hit_above) = ttl_learning::estimate_ttl(&samples, 20).unwrap();
    assert_eq!(ttl, 60);
    assert!((conf - 0.25).abs() < 1e-6);
    assert!((hit_at - 1.0).abs() < 1e-6);
    assert!(hit_above < 0.01);

    // High confidence with 20+ per bucket + DB integration
    let store = SqliteStore::in_memory().unwrap();
    let now = now_unix_ms();
    store
        .upsert_project("p-learn", Path::new("/tmp/p-learn"), None, now)
        .unwrap();
    store
        .insert_session(&SessionSnapshot {
            id: "p-learn:a:s1".into(),
            project_hash: "p-learn".into(),
            agent: "a".into(),
            conversation_id: "s1".into(),
            created_at: now,
            last_turn_at: now,
            last_model: Some("gemini/helium".into()),
            last_provider: Some("gemini".into()),
            context_tokens: 1000,
            turn_count: 40,
            total_cost_usd: 1.0,
            cold_miss_usd: 0.5,
            warm_model: None,
            warm_until_unix: None,
            status: "active".into(),
        })
        .unwrap();
    let mut turns = Vec::new();
    for i in 0..20 {
        turns.push(TurnRecord {
            session_id: "p-learn:a:s1".into(),
            project_hash: "p-learn".into(),
            agent: "a".into(),
            ts: now - (40 - i) * 1000,
            model_requested: "gemini/helium".into(),
            model_used: "gemini/helium".into(),
            provider: "gemini".into(),
            pause_seconds: Some(45.0),
            input_tokens: 500,
            cache_read_tokens: 9500,
            cache_create_tokens: 0,
            output_tokens: 100,
            cost_usd: 0.01,
            cold_miss_usd: 0.0,
            route_decision: "stay".into(),
            cache_prediction: "warm".into(),
            compacted: false,
            derived_from_body: false,
            accounting_status: AccountingStatus::Measured,
            response_cache_hit: false,
            latency_ms: Some(100),
        });
    }
    for i in 0..20 {
        turns.push(TurnRecord {
            session_id: "p-learn:a:s1".into(),
            project_hash: "p-learn".into(),
            agent: "a".into(),
            ts: now - (20 - i) * 1000,
            model_requested: "gemini/helium".into(),
            model_used: "gemini/helium".into(),
            provider: "gemini".into(),
            pause_seconds: Some(150.0),
            input_tokens: 10000,
            cache_read_tokens: 0,
            cache_create_tokens: 0,
            output_tokens: 100,
            cost_usd: 0.10,
            cold_miss_usd: 0.09,
            route_decision: "stay".into(),
            cache_prediction: "cold".into(),
            compacted: false,
            derived_from_body: false,
            accounting_status: AccountingStatus::Measured,
            response_cache_hit: false,
            latency_ms: Some(250),
        });
    }
    store.insert_turns_batch(turns).unwrap();

    let rows = ttl_learning::run_learning_cycle(
        &store,
        &TtlLearningConfig::default(),
        Some("p-learn"),
        now,
    )
    .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].learned_ttl_seconds, 60);
    assert!(rows[0].confidence >= 0.5);

    // Stale (>7d) falls back to config
    let mut stale = rows[0].clone();
    stale.confidence = 0.9;
    stale.last_updated_at = now - (8 * 24 * 3600 * 1000);
    let (resolved, src) =
        ttl_learning::resolve_effective_ttl(Some(&stale), 120, now, "gemini/helium");
    assert_eq!(resolved, 120);
    assert_eq!(src, "config");
}

// ===================== Phase E: Pause Prediction =====================

#[test]
fn phase_e_pause_prediction_and_adaptive_keepalive() {
    let pred = PausePredictor::new();
    let now = now_unix_ms();
    for _ in 0..10 {
        pred.observe("s1", "claude-code", 40.0, now);
    }
    let p = pred.predict("s1", "claude-code", now).unwrap();
    assert!((p.predicted_seconds - 40.0).abs() < 1.0);
    assert!(p.confidence >= 0.3);
    assert!(p.to_header_value().contains("40s"));
    assert!(PausePredictor::should_keepalive(Some(p), 120.0, 0.3));

    let long_pred = ember::prediction::PausePrediction {
        predicted_seconds: 250.0,
        confidence: 0.8,
        sample_count: 40,
    };
    assert!(!PausePredictor::should_keepalive(
        Some(long_pred),
        120.0,
        0.3
    ));
}

// ===================== Phase F: Subagent Awareness =====================

#[test]
fn phase_f_subagent_detection_and_cost_aggregation() {
    let tracker = SubagentTracker::new();
    let now = now_unix_ms();
    let shared_chunk = "A".repeat(120);
    tracker.record_activity("p1", "claude-code", "parent", now, 0, Some(&shared_chunk));

    // Temporal + content overlap detects parent
    let child_body =
        json!({"messages": [{"role": "user", "content": format!("Context: {shared_chunk} end")}]});
    let det = tracker
        .detect_parent(None, "p1", "claude-code", "child1", &child_body, now + 5000)
        .unwrap();
    assert_eq!(det.parent_session_id, "parent");
    assert_eq!(det.method, "temporal_content");

    // Explicit header overrides heuristic
    let det_hdr = tracker
        .detect_parent(
            Some("explicit-parent"),
            "p1",
            "claude-code",
            "child2",
            &child_body,
            now + 5000,
        )
        .unwrap();
    assert_eq!(det_hdr.parent_session_id, "explicit-parent");
    assert_eq!(det_hdr.method, "header");

    // Rapid-fire heuristic (>= 2 sessions within 15s)
    tracker.record_activity("p2", "aider", "r1", now, 0, None);
    tracker.record_activity("p2", "aider", "r2", now + 2000, 0, None);
    let det_rf = tracker
        .detect_parent(
            None,
            "p2",
            "aider",
            "r3",
            &json!({"messages": []}),
            now + 4000,
        )
        .unwrap();
    assert_eq!(det_rf.parent_session_id, "r1");
    assert_eq!(det_rf.method, "rapid_fire");

    // Cost aggregation across self + subagents
    let store = SqliteStore::in_memory().unwrap();
    store
        .upsert_project("p1", Path::new("/tmp/p1"), None, now)
        .unwrap();
    for (id, cost) in [("parent", 2.0), ("child", 0.75)] {
        store
            .insert_session(&SessionSnapshot {
                id: id.into(),
                project_hash: "p1".into(),
                agent: "claude-code".into(),
                conversation_id: id.into(),
                created_at: now,
                last_turn_at: now,
                last_model: Some("anthropic/claude-sonnet-4-5".into()),
                last_provider: Some("anthropic".into()),
                context_tokens: 1000,
                turn_count: 1,
                total_cost_usd: cost,
                cold_miss_usd: 0.0,
                warm_model: None,
                warm_until_unix: None,
                status: "active".into(),
            })
            .unwrap();
        store
            .insert_turns_batch(vec![TurnRecord {
                session_id: id.into(),
                project_hash: "p1".into(),
                agent: "claude-code".into(),
                ts: now,
                model_requested: "m".into(),
                model_used: "m".into(),
                provider: "anthropic".into(),
                pause_seconds: None,
                input_tokens: 100,
                cache_read_tokens: 0,
                cache_create_tokens: 0,
                output_tokens: 10,
                cost_usd: cost,
                cold_miss_usd: 0.0,
                route_decision: "pass_through".into(),
                cache_prediction: "first_turn".into(),
                compacted: false,
                derived_from_body: false,
                accounting_status: AccountingStatus::Measured,
                response_cache_hit: false,
                latency_ms: Some(10),
            }])
            .unwrap();
    }
    subagent::link_subagent(&store, "child", "parent", 1).unwrap();
    let agg = subagent::query_subagent_cost_breakdown(&store, "parent")
        .unwrap()
        .unwrap();
    assert!((agg.self_cost_usd - 2.0).abs() < 1e-6);
    assert!((agg.subagent_cost_usd - 0.75).abs() < 1e-6);
    assert!((agg.combined_cost_usd - 2.75).abs() < 1e-6);
}

// ===================== Phase G: Advisor + Anomalies =====================

#[test]
fn phase_g_advisor_and_anomaly_detectors() {
    let store = SqliteStore::in_memory().unwrap();
    let now = now_unix_ms();
    store
        .upsert_project("p-adv", Path::new("/tmp/p-adv"), None, now)
        .unwrap();
    store
        .insert_session(&SessionSnapshot {
            id: "p-adv:a:s1".into(),
            project_hash: "p-adv".into(),
            agent: "a".into(),
            conversation_id: "s1".into(),
            created_at: now,
            last_turn_at: now,
            last_model: Some("anthropic/claude-sonnet-4-5".into()),
            last_provider: Some("anthropic".into()),
            context_tokens: 95_000,
            turn_count: 25,
            total_cost_usd: 10.0,
            cold_miss_usd: 5.0,
            warm_model: None,
            warm_until_unix: None,
            status: "active".into(),
        })
        .unwrap();
    let turns: Vec<TurnRecord> = (0..25)
        .map(|i| TurnRecord {
            session_id: "p-adv:a:s1".into(),
            project_hash: "p-adv".into(),
            agent: "a".into(),
            ts: now - i * 1000,
            model_requested: "m".into(),
            model_used: "m".into(),
            provider: "anthropic".into(),
            pause_seconds: Some(200.0),
            input_tokens: 5000,
            cache_read_tokens: 0,
            cache_create_tokens: 0,
            output_tokens: 100,
            cost_usd: 0.4,
            cold_miss_usd: 0.2,
            route_decision: "pass_through".into(),
            cache_prediction: "cold".into(),
            compacted: false,
            derived_from_body: true,
            accounting_status: AccountingStatus::Measured,
            response_cache_hit: false,
            latency_ms: Some(100),
        })
        .collect();
    store.insert_turns_batch(turns).unwrap();

    let mut cfg = Config::default();
    cfg.routing.strategy = "pass_through".into();
    cfg.keepalive.enabled = false;
    cfg.compaction.enabled = false;
    let suggestions = advisor::generate_suggestions(&store, &cfg, "p-adv", now).unwrap();
    assert!(
        suggestions.len() >= 3,
        "expected >=3 advisor suggestions, got {}",
        suggestions.len()
    );

    let baseline = WindowMetrics {
        project_hash: "p-adv".into(),
        hit_rate: 0.90,
        cost_usd: 1.0,
        avg_latency_ms: 100.0,
        error_rate: 0.01,
        last_turn_ts: Some(now),
        ..Default::default()
    };
    let spike = WindowMetrics {
        project_hash: "p-adv".into(),
        hit_rate: 0.50,
        cost_usd: 1.20,
        avg_latency_ms: 200.0,
        error_rate: 0.05,
        last_turn_ts: Some(now - 5 * 3600 * 1000),
        ..Default::default()
    };
    let found = anomalies::evaluate_windows(&baseline, &spike, now);
    assert_eq!(
        found.len(),
        5,
        "all 5 anomaly detectors should fire on synthetic spike"
    );

    let calm = WindowMetrics {
        project_hash: "p-adv".into(),
        hit_rate: 0.88,
        cost_usd: 1.02,
        avg_latency_ms: 110.0,
        error_rate: 0.015,
        last_turn_ts: Some(now - 1000),
        ..Default::default()
    };
    assert!(anomalies::evaluate_windows(&baseline, &calm, now).is_empty());
}

// ===================== Phase H: Proactive Pre-warming =====================

#[test]
fn phase_h_prewarm_trigger_conditions_and_cost_cap() {
    let cfg = PrewarmConfig {
        enabled: true,
        min_session_tokens: 30_000,
        max_per_session: 3,
        max_cost_usd: 0.05,
    };
    let pred = Some(ember::prediction::PausePrediction {
        predicted_seconds: 60.0,
        confidence: 0.8,
        sample_count: 30,
    });
    assert!(prewarm::should_prewarm(
        &cfg, 50_000, pred, 120.0, 0, 0.0, true
    ));
    assert!(!prewarm::should_prewarm(
        &cfg, 10_000, pred, 120.0, 0, 0.0, true
    )); // below min tokens
    assert!(!prewarm::should_prewarm(
        &cfg, 50_000, pred, 120.0, 3, 0.0, true
    )); // max_per_session hit
    assert!(!prewarm::should_prewarm(
        &cfg, 50_000, pred, 120.0, 0, 0.05, true
    )); // cost cap hit
    assert!(!prewarm::should_prewarm(
        &cfg, 50_000, pred, 120.0, 0, 0.0, false
    )); // unsupported provider

    let disabled = PrewarmConfig::default();
    assert!(!prewarm::should_prewarm(
        &disabled, 50_000, pred, 120.0, 0, 0.0, true
    ));

    // Confirm response cache config default is opt-in false
    assert!(!ResponseCacheConfig::default().enabled);
}

#[tokio::test]
async fn phase_b_streaming_partial_failure_not_cached() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string("event: message_start\ndata: {\"message\":{\"usage\":{\"input_tokens\":100}}}\n\nevent: error\ndata: {\"error\":{\"type\":\"overloaded\"}}\n\n"),
        )
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.anthropic.base_url = mock.uri();
    cfg.response_cache.enabled = true;
    let srv = TestServer::start_in_memory(cfg).await;

    let req = json!({
        "model": "claude-sonnet-4-5",
        "stream": true,
        "messages": [{"role": "user", "content": "explain partial stream failure"}]
    });

    let r1 = srv
        .client
        .post(format!("{}/v1/messages", srv.base_url))
        .header("x-ember-project", "/tmp/partial-err")
        .header("x-ember-session", "pe1")
        .json(&req)
        .send()
        .await
        .unwrap();
    let _ = r1.bytes().await.unwrap();

    let hash = project_hash("/tmp/partial-err");
    let entries = srv
        .state
        .store
        .list_response_cache_entries(&hash, 10, 0)
        .unwrap();
    assert!(
        entries.is_empty(),
        "partial/error stream must never be cached"
    );
}

#[tokio::test]
async fn phase_e_header_present_after_two_turns() {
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

    let body = json!({
        "model": "claude-sonnet-4-5",
        "messages": [{"role": "user", "content": "hello"}]
    });
    let mut last_pred = None;
    for _ in 0..3 {
        let r = srv
            .client
            .post(format!("{}/v1/messages", srv.base_url))
            .header("x-ember-project", "/tmp/pred-hdr")
            .header("x-ember-session", "ph1")
            .json(&body)
            .send()
            .await
            .unwrap();
        last_pred = r
            .headers()
            .get("x-ember-next-pause-prediction")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
    }
    let pred_hdr = last_pred.expect("X-Ember-Next-Pause-Prediction should be set after 2+ turns");
    assert!(pred_hdr.contains("confidence:"), "got header: {pred_hdr}");
}

#[test]
fn phase_c_warm_alternative_routing() {
    use ember::config::{CacheAwareConfig, CacheTtlConfig, RoutingConfig};
    use ember::router::{self, RouteDecision};
    use ember::ttl::TtlRegistry;
    use std::collections::BTreeMap;

    let mut models = BTreeMap::new();
    models.insert("gemini/helium".into(), "120s".into());
    models.insert("gemini/hydrogen".into(), "300s".into());
    let ttl = TtlRegistry::from_config(&CacheTtlConfig {
        enabled: true,
        default: "300s".into(),
        models,
    });
    let cfg = RoutingConfig {
        strategy: "cache_aware".into(),
        cache_aware: CacheAwareConfig {
            warm_alternatives: vec!["gemini/hydrogen".into()],
            keep_warm: true,
        },
        subagent: Default::default(),
    };

    // Cold target + warm alternative -> routes to warm alternative
    let d1 = router::decide_warm_first(
        &cfg,
        &ttl,
        None,
        "gemini/helium",
        Some("abc123"),
        &["gemini/hydrogen".to_string()],
        1_000_000_000,
        |_| true,
    );
    assert_eq!(
        d1,
        RouteDecision::SwitchCold {
            from: "gemini/helium".into(),
            to: "gemini/hydrogen".into(),
            reason: "warm_alternative"
        }
    );

    // Warm target -> stays on target
    let d2 = router::decide_warm_first(
        &cfg,
        &ttl,
        None,
        "gemini/helium",
        Some("abc123"),
        &["gemini/helium".to_string()],
        1_000_000_000,
        |_| true,
    );
    assert_eq!(
        d2,
        RouteDecision::KeepWarm {
            model: "gemini/helium".into(),
            reason: "cache_warm"
        }
    );
}
