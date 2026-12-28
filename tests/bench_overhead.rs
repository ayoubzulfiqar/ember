use ember::config::{CacheAwareConfig, CacheTtlConfig, Config, ConfigStore, RoutingConfig};
use ember::keepalive::KeepaliveRegistry;
use ember::providers::anthropic::AnthropicProvider;
use ember::proxy::handlers::AppState;
use ember::proxy::sse;
use ember::router;
use ember::session::cache::SessionCache;
use ember::session::key::SessionKey;
use ember::session::state::CachedSession;
use ember::session::store::SqliteStore;
use ember::session::write_behind::WriteBehind;
use ember::ttl::TtlRegistry;
use ember::util::now_unix_nanos;
use futures::stream;
use serde_json::json;
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
#[ignore]
fn bench_hot_path_micro() {
    // 1. bench_router_decision
    let mut models = BTreeMap::new();
    models.insert("gemini/helium".into(), "120s".into());
    models.insert("gemini/hydrogen".into(), "300s".into());
    let ttl = TtlRegistry::from_config(&CacheTtlConfig {
        enabled: true,
        default: "300s".into(),
        models,
    });
    let rcfg = RoutingConfig {
        strategy: "cache_aware".into(),
        cache_aware: CacheAwareConfig {
            warm_alternatives: vec!["gemini/hydrogen".into()],
            keep_warm: true,
        },
        subagent: Default::default(),
    };
    let key = SessionKey::new("aaaaaaaaaaaaaaaa", "claude-code", "bbbbbbbbbbbbbbbb");
    let now = now_unix_nanos();
    let sess = Arc::new(CachedSession::new(key.clone(), now));
    sess.set_last_model(Arc::from("gemini/helium"));
    sess.set_turn_count(5);

    let iters = 100_000u32;
    let t0 = Instant::now();
    for i in 0..iters {
        let d = router::decide(
            &rcfg,
            &ttl,
            Some(&sess),
            "gemini/helium",
            now + (i as u64 % 200) * 1_000_000_000,
        );
        std::hint::black_box(d);
    }
    let router_ns = t0.elapsed().as_nanos() / iters as u128;
    println!("bench_router_decision: {router_ns} ns/op (target < 500 ns)");

    // 2. bench_session_cache_hit
    let cache = SessionCache::new(4096, Duration::from_secs(3600));
    cache.insert(Arc::clone(&sess));
    let t1 = Instant::now();
    for _ in 0..iters {
        let s = cache.get(&key);
        std::hint::black_box(s);
    }
    let cache_ns = t1.elapsed().as_nanos() / iters as u128;
    println!("bench_session_cache_hit: {cache_ns} ns/op (target < 200 ns)");

    // 3. bench_body_parse_full (50KB JSON)
    let filler = "x".repeat(50_000);
    let body_50k = serde_json::to_vec(&json!({
        "model": "claude-sonnet-4-5",
        "user": "dev",
        "messages": [{"role": "user", "content": filler}]
    }))
    .unwrap();
    let parse_iters = 1_000u32;
    let t2 = Instant::now();
    for _ in 0..parse_iters {
        let v: serde_json::Value = serde_json::from_slice(&body_50k).unwrap();
        std::hint::black_box(v);
    }
    let parse_us = t2.elapsed().as_micros() / parse_iters as u128;
    println!("bench_body_parse_full (50KB): {parse_us} us/op (target < 3000 us)");
}

#[tokio::test]
#[ignore]
async fn bench_sse_forward_1mb() {
    let chunk_data = "data: {\"type\":\"content_block_delta\",\"delta\":{\"text\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}}\n\n";
    let repeats = (1_048_576 / chunk_data.len()) + 1;
    let mut payload = String::with_capacity(repeats * chunk_data.len());
    for _ in 0..repeats {
        payload.push_str(chunk_data);
    }
    let bytes = axum::body::Bytes::from(payload);
    let chunks = vec![Ok(bytes)];
    let provider = AnthropicProvider::new("http://127.0.0.1".into());
    let t0 = Instant::now();
    let mut total_bytes = 0usize;
    let _u = sse::forward_sse(
        stream::iter(chunks),
        move |b| {
            total_bytes += b.len();
            std::hint::black_box(total_bytes);
            Ok(())
        },
        &provider,
    )
    .await;
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("bench_sse_forward_1mb: {elapsed_ms:.2} ms (target < 5 ms)");
}

#[tokio::test]
#[ignore]
async fn bench_e2e_local_overhead() {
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
    let store = SqliteStore::in_memory().unwrap();
    let config_store = Arc::new(ConfigStore::new(
        cfg.clone(),
        PathBuf::from("/tmp/none.toml"),
    ));
    let cache = SessionCache::new(4096, Duration::from_secs(3600));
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

    let body = json!({
        "model": "claude-sonnet-4-5",
        "messages": [{"role": "user", "content": "bench"}]
    });

    // Warmup
    for _ in 0..10 {
        let _ = client
            .post(format!("{}/v1/messages", mock.uri()))
            .json(&body)
            .send()
            .await
            .unwrap();
        let _ = client
            .post(format!("http://{addr}/v1/messages"))
            .header("x-ember-project", "/tmp/bench")
            .header("x-ember-session", "b1")
            .json(&body)
            .send()
            .await
            .unwrap();
    }

    let n = 200usize;
    let mut direct_us = Vec::with_capacity(n);
    let mut proxy_us = Vec::with_capacity(n);

    for _ in 0..n {
        let t0 = Instant::now();
        let _ = client
            .post(format!("{}/v1/messages", mock.uri()))
            .json(&body)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        direct_us.push(t0.elapsed().as_micros() as u64);

        let t1 = Instant::now();
        let _ = client
            .post(format!("http://{addr}/v1/messages"))
            .header("x-ember-project", "/tmp/bench")
            .header("x-ember-session", "b1")
            .json(&body)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        proxy_us.push(t1.elapsed().as_micros() as u64);
    }

    let mut overhead_us: Vec<_> = direct_us
        .iter()
        .zip(&proxy_us)
        .map(|(direct, proxy)| proxy.saturating_sub(*direct))
        .collect();
    direct_us.sort_unstable();
    proxy_us.sort_unstable();
    overhead_us.sort_unstable();
    let p50 = n / 2;
    let p99 = n * 99 / 100;
    println!(
        "e2e direct p50={:.2}ms p99={:.2}ms | proxy p50={:.2}ms p99={:.2}ms | paired overhead p50={:.2}ms p99={:.2}ms",
        direct_us[p50] as f64 / 1000.0, direct_us[p99] as f64 / 1000.0,
        proxy_us[p50] as f64 / 1000.0, proxy_us[p99] as f64 / 1000.0,
        overhead_us[p50] as f64 / 1000.0, overhead_us[p99] as f64 / 1000.0,
    );

    let batches = futures::future::join_all((0..8).map(|worker| {
        let proxy_url = format!("http://{addr}/v1/messages");
        let direct_url = format!("{}/v1/messages", mock.uri());
        let session = format!("parallel-{worker}");
        let body = &body;
        let client = &client;
        async move {
            let mut samples = Vec::with_capacity(25);
            for _ in 0..25 {
                let start = Instant::now();
                client
                    .post(&direct_url)
                    .json(body)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .bytes()
                    .await
                    .unwrap();
                let direct = start.elapsed();
                let start = Instant::now();
                client
                    .post(&proxy_url)
                    .header("x-ember-project", "/tmp/bench")
                    .header("x-ember-session", &session)
                    .json(body)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .bytes()
                    .await
                    .unwrap();
                samples.push(start.elapsed().saturating_sub(direct));
            }
            samples
        }
    }))
    .await;
    let mut concurrent: Vec<_> = batches.into_iter().flatten().collect();
    concurrent.sort_unstable();
    println!(
        "8 concurrent clients paired proxy overhead p99={:.2}ms",
        concurrent[concurrent.len() * 99 / 100].as_secs_f64() * 1000.0
    );
}
