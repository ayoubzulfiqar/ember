mod common;

use common::TestServer;
use ember::config::{deprecated_warnings_in_toml, migrate_deprecated_toml, Config};
use ember::session::key::project_hash;
use ember::util::now_unix_nanos;
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[test]
fn phase_a_defaults_and_migration() {
    let cfg = Config::default();
    assert!(
        cfg.keepalive.enabled,
        "keepalive should default to enabled (extend-first)"
    );
    assert!((cfg.keepalive.cost_warning_usd - 0.01).abs() < 1e-9);
    assert!(!cfg.routing.cache_aware.warm_alternatives.is_empty());

    let legacy_toml = r#"
# keep this comment
[routing.cache_aware]
cold_tier_order = ["gemini/hydrogen"]
keep_warm = true
"#;
    let warnings = deprecated_warnings_in_toml(legacy_toml);
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("cold_tier_order"));
    assert!(warnings[0].contains("warm_alternatives"));

    let parsed = Config::from_toml_str(legacy_toml).unwrap();
    assert_eq!(
        parsed.routing.cache_aware.warm_alternatives,
        vec!["gemini/hydrogen".to_string()]
    );

    let (migrated, count) = migrate_deprecated_toml(legacy_toml);
    assert_eq!(count, 1);
    assert!(migrated.contains("# keep this comment"));
    assert!(migrated.contains("warm_alternatives = [\"gemini/hydrogen\"]"));
    assert!(!migrated.contains("cold_tier_order"));
    assert!(deprecated_warnings_in_toml(&migrated).is_empty());
}

#[test]
fn phase_a_gemini_explicit_config_validation() {
    assert!(Config::from_toml_str(
        r#"
[providers."gemini-exp"]
type = "gemini-compatible"
base_url = "https://generativelanguage.googleapis.com"
caching = "explicit"
explicit_ttl = "600s"
"#
    )
    .is_ok());

    assert!(Config::from_toml_str(
        r#"
[providers.gemini]
caching = "bogus"
"#
    )
    .is_err());

    assert!(Config::from_toml_str(
        r#"
[providers.gemini]
caching = "explicit"
explicit_ttl = "7200s"
"#
    )
    .is_err());
}

#[tokio::test]
async fn phase_a_gemini_explicit_cached_contents_lifecycle() {
    let mock = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/cachedContents"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "name": "cachedContents/abc123",
            "usageMetadata": { "totalTokenCount": 42000 }
        })))
        .expect(1)
        .mount(&mock)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1beta/models/helium:generateContent"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string(include_str!("fixtures/gemini_response.json")),
        )
        .expect(2)
        .mount(&mock)
        .await;

    Mock::given(method("DELETE"))
        .and(path("/v1beta/cachedContents/abc123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&mock)
        .await;

    let mut cfg = Config::default();
    cfg.providers.gemini.base_url = mock.uri();
    cfg.providers.gemini.caching = Some("explicit".into());
    cfg.providers.gemini.explicit_ttl = Some("600s".into());

    let srv = TestServer::start_in_memory(cfg).await;
    let proj_path = "/tmp/gemini-explicit-test";
    let hash = project_hash(proj_path);

    let body = json!({
        "systemInstruction": { "parts": [{ "text": "You are a coding assistant." }] },
        "contents": [
            { "role": "user", "parts": [{ "text": "Long shared context" }] },
            { "role": "user", "parts": [{ "text": "Turn 1 question" }] }
        ]
    });

    let r1 = srv
        .client
        .post(format!(
            "{}/v1beta/models/helium:generateContent",
            srv.base_url
        ))
        .header("x-ember-project", proj_path)
        .header("x-ember-session", "g-sess-1")
        .header("x-goog-api-key", "test-key")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), 200);

    // Second request should reuse cachedContents/abc123 without creating another cache.
    let r2 = srv
        .client
        .post(format!(
            "{}/v1beta/models/helium:generateContent",
            srv.base_url
        ))
        .header("x-ember-project", proj_path)
        .header("x-ember-session", "g-sess-1")
        .header("x-goog-api-key", "test-key")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), 200);

    // Confirm prefix warmth was persisted with source = explicit_create.
    let warmth = srv
        .state
        .store
        .query_project_prefix_warmth(&hash, ember::util::now_unix_ms())
        .unwrap();
    assert!(
        warmth.iter().any(|w| w.source == "explicit_create"),
        "expected explicit_create entry in warmth, got {warmth:?}"
    );

    // Verify cleanup_expired sends DELETE when idle > explicit_ttl.
    let future_nanos = now_unix_nanos().saturating_add(700_000_000_000);
    let cleaned = srv
        .state
        .gemini_cache
        .cleanup_expired(&srv.client, future_nanos)
        .await;
    assert_eq!(cleaned, 1);
    assert_eq!(srv.state.gemini_cache.active_count(), 0);
}
