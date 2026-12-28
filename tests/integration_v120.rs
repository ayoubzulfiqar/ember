use ember::config::{Config, ProviderEndpointConfig};
use ember::providers::detect::{
    self, detect_from_env, is_localhost_url, probe_explicit_url, probe_url, ProbeOutcome,
};
use ember::providers::extractors::{
    extract_aider, extract_claude_env, extract_codex, extract_continue, extract_litellm,
    extract_opencode,
};
use ember::providers::manifest::{
    load_builtin_manifests, load_manifest_file, load_manifests_from_dirs, looks_like_inline_secret,
    mask_api_key, render_manifest_template, ProviderType,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

// ===================== Phase A: Manifests =====================

#[test]
fn phase_a_builtin_25_manifests_load_and_validate() {
    let map = load_builtin_manifests().expect("built-in manifests should all validate");
    assert!(
        map.len() >= 25,
        "expected >= 25 built-in provider manifests, got {}",
        map.len()
    );
    for required in [
        "anthropic",
        "openai",
        "google",
        "groq",
        "together",
        "deepseek",
        "mistral",
        "cohere",
        "openrouter",
        "perplexity",
        "fireworks",
        "xai",
        "azure-openai",
        "bedrock",
        "vertex-ai",
        "ollama",
        "lmstudio",
        "vllm",
        "llamacpp",
        "textgen-webui",
        "litellm-proxy",
    ] {
        assert!(map.contains_key(required), "missing manifest: {required}");
    }
}

#[test]
fn phase_a_user_and_project_manifest_overrides_and_malformed_fails() {
    let user_dir = tempfile::tempdir().unwrap();
    let proj_dir = tempfile::tempdir().unwrap();

    std::fs::write(
        user_dir.path().join("groq.toml"),
        render_manifest_template(
            "groq",
            ProviderType::OpenAiCompatible,
            "https://custom-user.groq.example/v1",
            "CUSTOM_GROQ_KEY",
            None,
        ),
    )
    .unwrap();

    let loaded = load_manifests_from_dirs(Some(user_dir.path()), None).unwrap();
    let groq = loaded.iter().find(|m| m.provider.name == "groq").unwrap();
    assert_eq!(
        groq.provider.base_url,
        "https://custom-user.groq.example/v1"
    );
    assert_eq!(groq.provider.api_key_env, "CUSTOM_GROQ_KEY");

    std::fs::write(
        proj_dir.path().join("groq.toml"),
        render_manifest_template(
            "groq",
            ProviderType::OpenAiCompatible,
            "https://custom-proj.groq.example/v1",
            "PROJ_GROQ_KEY",
            None,
        ),
    )
    .unwrap();

    let loaded2 = load_manifests_from_dirs(Some(user_dir.path()), Some(proj_dir.path())).unwrap();
    let groq2 = loaded2.iter().find(|m| m.provider.name == "groq").unwrap();
    assert_eq!(
        groq2.provider.base_url,
        "https://custom-proj.groq.example/v1"
    );

    let bad = user_dir.path().join("broken.toml");
    std::fs::write(&bad, "this is not valid toml [[[").unwrap();
    assert!(load_manifest_file(&bad).is_err());
    assert!(load_manifests_from_dirs(Some(user_dir.path()), None).is_err());
}

#[test]
fn phase_a_resolve_api_key_missing_errors_clearly() {
    let ep = ProviderEndpointConfig {
        base_url: "https://api.example.com/v1".into(),
        provider_type: Some("openai-compatible".into()),
        caching: None,
        explicit_ttl: None,
        api_key_env: Some("EMBER_TEST_DEFINITELY_UNSET_KEY_999".into()),
        headers: BTreeMap::new(),
    };
    let err = ep.resolve_api_key().unwrap_err().to_string();
    assert!(err.contains("EMBER_TEST_DEFINITELY_UNSET_KEY_999"));
}

#[test]
fn phase_a_config_keeps_api_key_env_name_only() {
    let cfg = Config::from_toml_str(
        r#"
[providers.groq]
type = "openai-compatible"
base_url = "https://api.groq.com/openai/v1"
api_key_env = "GROQ_API_KEY"
"#,
    )
    .unwrap();
    let ep = cfg.providers.get("groq").unwrap();
    assert_eq!(ep.api_key_env.as_deref(), Some("GROQ_API_KEY"));
}

// ===================== Phase B: Env-var detection & masking =====================

#[test]
fn phase_b_env_detection_primary_alt_generic_and_masking() {
    assert_eq!(mask_api_key("sk-abcdefghijklm1234"), "sk-a...1234");
    assert_eq!(mask_api_key("sk-1234567"), "sk-1...");
    assert_eq!(mask_api_key("short"), "...");

    let manifests: Vec<_> = load_builtin_manifests().unwrap().into_values().collect();
    let mut env = BTreeMap::new();
    env.insert(
        "GROQ_API_KEY".into(),
        "gsk_primary_secret_value_1111".into(),
    );
    env.insert("GROQ_KEY".into(), "gsk_alt_secret_value_2222".into());
    env.insert("GOOGLE_API_KEY".into(), "AIzaSyAltKey123456".into());
    env.insert("OPENAI_BASE_URL".into(), "https://my-proxy.local/v1".into());
    env.insert("OPENAI_API_KEY".into(), "sk-custom-999988887777".into());

    let hits = detect_from_env(&manifests, &env);
    let groq = hits.iter().find(|h| h.name == "groq").unwrap();
    assert_eq!(groq.api_key_env, "GROQ_API_KEY");
    assert_eq!(groq.masked_key.as_deref(), Some("gsk_...1111"));

    let google = hits.iter().find(|h| h.name == "google").unwrap();
    assert_eq!(google.api_key_env, "GOOGLE_API_KEY");

    let custom = hits.iter().find(|h| h.name == "custom-openai-1").unwrap();
    assert_eq!(custom.base_url, "https://my-proxy.local/v1");
    assert_eq!(custom.api_key_env, "OPENAI_API_KEY");
}

// ===================== Phase C: Local-endpoint probing =====================

#[test]
fn phase_c_localhost_safety_guard() {
    assert!(is_localhost_url("http://127.0.0.1:11434/api/tags"));
    assert!(is_localhost_url("http://localhost:1234/v1/models"));
    assert!(!is_localhost_url("http://0.0.0.0:11434/api/tags"));
    assert!(!is_localhost_url("http://192.168.1.50:11434/api/tags"));
    assert!(!is_localhost_url("https://api.openai.com/v1/models"));
}

#[tokio::test]
async fn phase_c_probe_mock_localhost_and_failures() {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"id": "m1"}, {"id": "m2"}]
        })))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/bad-status"))
        .respond_with(ResponseTemplate::new(500).set_body_string("err"))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/ambiguous"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>hello</html>"))
        .mount(&mock)
        .await;
    Mock::given(method("GET"))
        .and(path("/slow"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(500))
                .set_body_json(json!({"models": []})),
        )
        .mount(&mock)
        .await;

    let hit = probe_explicit_url(&mock.uri(), 1000).await.unwrap();
    assert_eq!(hit.source, "probe");
    assert!(hit.notes.iter().any(|n| n.contains("models: 2")));

    let client = reqwest::Client::new();
    assert_eq!(
        probe_url(&client, &format!("{}/bad-status", mock.uri()), 500, 200).await,
        ProbeOutcome::Unavailable
    );
    assert!(matches!(
        probe_url(&client, &format!("{}/ambiguous", mock.uri()), 500, 200).await,
        ProbeOutcome::Ambiguous(_)
    ));
    assert_eq!(
        probe_url(&client, &format!("{}/slow", mock.uri()), 50, 200).await,
        ProbeOutcome::Unavailable
    );
    // Closed port returns Unavailable cleanly
    assert_eq!(
        probe_url(&client, "http://127.0.0.1:1/v1/models", 200, 200).await,
        ProbeOutcome::Unavailable
    );
}

// ===================== Phase D: Config-file scraping =====================

#[test]
fn phase_d_extractors_security_and_read_only() {
    let manifests: Vec<_> = load_builtin_manifests().unwrap().into_values().collect();
    let dir = tempfile::tempdir().unwrap();

    // LiteLLM YAML
    let litellm_path = dir.path().join("litellm.yaml");
    let litellm_raw = r#"
model_list:
  - model_name: gpt-4o
    litellm_params:
      model: openai/gpt-4o
      api_key: os.environ/OPENAI_API_KEY
      api_base: https://api.openai.com/v1
  - model_name: groq-llama
    litellm_params:
      model: groq/llama-3.1-70b
      api_key: os.environ/GROQ_API_KEY
"#;
    std::fs::write(&litellm_path, litellm_raw).unwrap();
    let l_hits = extract_litellm(&litellm_path, &manifests).unwrap();
    assert_eq!(l_hits.len(), 2);
    assert_eq!(l_hits[0].name, "openai");
    assert!((l_hits[0].confidence - 0.9).abs() < 1e-4);
    assert_eq!(l_hits[1].name, "groq");
    assert!((l_hits[1].confidence - 0.7).abs() < 1e-4);
    assert_eq!(std::fs::read_to_string(&litellm_path).unwrap(), litellm_raw);

    // Continue JSON (normal + inline secret refusal)
    let cont_path = dir.path().join("continue.json");
    std::fs::write(
        &cont_path,
        json!({
            "models": [
                {"provider": "openai", "apiKey": "${{ secrets.OPENAI_API_KEY }}"},
                {"provider": "anthropic", "apiKey": "sk-ant-inline-secret-1234567890"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let c_hits = extract_continue(&cont_path, &manifests).unwrap();
    assert_eq!(c_hits.len(), 1);
    assert_eq!(c_hits[0].name, "openai");

    // Aider YAML
    let aider_path = dir.path().join("aider.yml");
    std::fs::write(
        &aider_path,
        "model: gpt-4o\nopenai-api-key: env:OPENAI_API_KEY\n",
    )
    .unwrap();
    let a_hits = extract_aider(&aider_path, &manifests).unwrap();
    assert_eq!(a_hits.len(), 1);
    assert_eq!(a_hits[0].name, "openai");
    assert_eq!(a_hits[0].api_key_env, "OPENAI_API_KEY");

    // Codex TOML
    let codex_path = dir.path().join("codex.toml");
    std::fs::write(
        &codex_path,
        "[providers.openai]\nbase_url = \"https://api.openai.com/v1\"\n",
    )
    .unwrap();
    let cx_hits = extract_codex(&codex_path, &manifests).unwrap();
    assert_eq!(cx_hits.len(), 1);
    assert_eq!(cx_hits[0].name, "openai");

    // Claude Code settings.json: refuse inline secret
    let claude_path = dir.path().join("claude.json");
    std::fs::write(
        &claude_path,
        json!({"env": {"ANTHROPIC_API_KEY": "sk-ant-real-secret-value-9999"}}).to_string(),
    )
    .unwrap();
    assert!(extract_claude_env(&claude_path, &manifests)
        .unwrap()
        .is_empty());

    // OpenCode JSON
    let opencode_path = dir.path().join("opencode.json");
    std::fs::write(
        &opencode_path,
        json!({
            "providers": {
                "groq": {"baseURL": "https://api.groq.com/openai/v1", "apiKey": "${GROQ_API_KEY}"}
            }
        })
        .to_string(),
    )
    .unwrap();
    let oc_hits = extract_opencode(&opencode_path, &manifests).unwrap();
    assert_eq!(oc_hits.len(), 1);
    assert_eq!(oc_hits[0].name, "groq");

    // Malformed & missing files handled cleanly
    let bad_yaml = dir.path().join("bad.yaml");
    std::fs::write(&bad_yaml, "not_a_litellm_file: true").unwrap();
    assert!(extract_litellm(&bad_yaml, &manifests).is_err());
    assert!(extract_codex(
        Path::new("/tmp/does-not-exist-ember-12345.toml"),
        &manifests
    )
    .is_err());

    assert!(looks_like_inline_secret("sk-1234567890abcdef"));
    assert!(looks_like_inline_secret("gsk_abcdef123456"));
    assert!(!looks_like_inline_secret("os.environ/GROQ_API_KEY"));
    assert!(!looks_like_inline_secret("${GROQ_API_KEY}"));
}

// ===================== Phase E & Security: Write/Validate/Remove =====================

#[tokio::test]
async fn phase_e_write_config_backup_idempotent_and_no_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("default-config.toml");

    let manifests: Vec<_> = load_builtin_manifests().unwrap().into_values().collect();
    let mut env = BTreeMap::new();
    let raw_secret = "gsk_super_secret_should_never_be_written_98765";
    env.insert("GROQ_API_KEY".into(), raw_secret.into());
    let hits = detect_from_env(&manifests, &env);

    // 1st write creates config with api_key_env name only
    let (added1, bak1) =
        ember::cli::providers::write_providers_to_config(&cfg_path, &hits).unwrap();
    assert_eq!(added1, 1);
    assert!(bak1.is_none());

    let text = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(text.contains("api_key_env = \"GROQ_API_KEY\""));
    assert!(
        !text.contains(raw_secret),
        "secret value must NEVER be written to config!"
    );
    assert!(!text.contains("gsk_"));

    // 2nd write is idempotent and creates backup
    let (added2, bak2) =
        ember::cli::providers::write_providers_to_config(&cfg_path, &hits).unwrap();
    assert_eq!(added2, 0);
    assert!(bak2.is_some());

    // Validate succeeds on healthy config
    ember::cli::providers::validate(None, false, Some(&cfg_path))
        .await
        .unwrap();

    // Remove deletes provider and keeps backup
    ember::cli::providers::remove("groq", true, Some(&cfg_path)).unwrap();
    let after = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(!after.contains("[providers.groq]"));
}

#[tokio::test]
async fn phase_e_discover_respects_no_probe_and_no_scrape() {
    let manifests: Vec<_> = load_builtin_manifests().unwrap().into_values().collect();
    let report = detect::discover_all(&manifests, false, false, false, None).await;
    assert!(report.env_hits.is_empty());
    assert!(report.probe_hits.is_empty());
    assert!(report.config_hits.is_empty());
    assert!(report.proposals.is_empty());
}
