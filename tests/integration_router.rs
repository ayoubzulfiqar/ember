use ember::config::{CacheAwareConfig, CacheTtlConfig, RoutingConfig};
use ember::report;
use ember::router::{self, RouteDecision};
use ember::session::key::SessionKey;
use ember::session::state::{CachedSession, SessionSnapshot, TurnRecord};
use ember::session::store::SqliteStore;
use ember::ttl::TtlRegistry;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn test_router_cold_vs_warm_and_attribution_fixture() {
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
            warm_alternatives: vec!["gemini/hydrogen".into(), "gemini/helium".into()],
            keep_warm: true,
        },
        subagent: Default::default(),
    };

    let base = 10_000_000_000_000u64;
    let session = CachedSession::new(SessionKey::new("proj1", "claude-code", "conv1"), base);
    session.set_last_model(Arc::from("gemini/helium"));
    session.set_turn_count(1);

    assert!(matches!(
        router::decide(
            &cfg,
            &ttl,
            Some(&session),
            "gemini/helium",
            base + 60_000_000_000
        ),
        RouteDecision::KeepWarm { .. }
    ));
    assert!(matches!(
        router::decide(&cfg, &ttl, Some(&session), "gemini/helium", base + 180_000_000_000),
        RouteDecision::SwitchCold { ref to, .. } if to == "gemini/hydrogen"
    ));

    // Verify hand-computed attribution fixture across 5 turns / buckets
    let store = SqliteStore::in_memory().unwrap();
    let now_ms = 1_700_000_000_000i64;
    store
        .upsert_project("p1", Path::new("/tmp/myapp"), Some("myapp"), now_ms)
        .unwrap();
    store
        .insert_session(&SessionSnapshot {
            id: "p1:claude-code:s1".into(),
            project_hash: "p1".into(),
            agent: "claude-code".into(),
            conversation_id: "s1".into(),
            created_at: now_ms,
            last_turn_at: now_ms,
            last_model: Some("gemini/helium".into()),
            last_provider: Some("gemini".into()),
            context_tokens: 50_000,
            turn_count: 5,
            total_cost_usd: 10.0,
            cold_miss_usd: 4.0,
            warm_model: None,
            warm_until_unix: None,
            status: "active".into(),
        })
        .unwrap();

    let fixture_turns = vec![
        (30.0, "gemini/helium", 500, 49500, 1.0, 0.0),
        (90.0, "gemini/helium", 50000, 0, 2.0, 1.5),
        (150.0, "gemini/helium", 50000, 0, 2.5, 1.8),
        (240.0, "gemini/helium", 50000, 0, 2.5, 1.8),
        (400.0, "gemini/hydrogen", 500, 49500, 0.5, 0.0),
    ];
    let records: Vec<TurnRecord> = fixture_turns
        .into_iter()
        .map(|(pause, model, inp, cr, cost, cold)| TurnRecord {
            session_id: "p1:claude-code:s1".into(),
            project_hash: "p1".into(),
            agent: "claude-code".into(),
            ts: now_ms - 1000,
            model_requested: model.into(),
            model_used: model.into(),
            provider: "gemini".into(),
            pause_seconds: Some(pause),
            input_tokens: inp,
            cache_read_tokens: cr,
            cache_create_tokens: 0,
            output_tokens: 100,
            cost_usd: cost,
            cold_miss_usd: cold,
            route_decision: "stay".into(),
            cache_prediction: "warm".into(),
            compacted: false,
            derived_from_body: false,
            accounting_status: ember::session::state::AccountingStatus::Measured,
            response_cache_hit: false,
            latency_ms: None,
        })
        .collect();
    store.insert_turns_batch(records).unwrap();

    let rows =
        report::attribution_pause_bucket(&store, "p1", Duration::from_secs(3600), now_ms).unwrap();
    assert_eq!(rows.len(), 5);
    let total: f64 = rows.iter().map(|r| r.total_usd).sum();
    let cold: f64 = rows.iter().map(|r| r.cold_miss_usd).sum();
    assert!((total - 8.5).abs() < 1e-6);
    assert!((cold - 5.1).abs() < 1e-6);

    let table = report::format_pause_bucket_table("/tmp/myapp", "p1", &rows);
    assert!(table.contains("0-60s"));
    assert!(table.contains("60-120s"));
    assert!(table.contains("120-180s"));
    assert!(table.contains("180-300s"));
    assert!(table.contains("300-600s"));
    assert!(table.contains("Cold-miss overhead: 60.0% of total spend"));
}
