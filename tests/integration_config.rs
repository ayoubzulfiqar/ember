use ember::config::layers::{resolve_config_from_paths, LayerCache};
use ember::config::{Config, ConfigStore};
use std::path::PathBuf;
use std::time::Duration;

#[test]
fn test_six_layer_config_merge() {
    let home = tempfile::tempdir().unwrap();
    let proj = tempfile::tempdir().unwrap();

    // Layer 2: global default
    let global_cfg = home.path().join("default-config.toml");
    std::fs::write(
        &global_cfg,
        r#"
[cache_ttl]
default = "240s"
[cache_ttl.models]
"gemini/helium" = "110s"
"#,
    )
    .unwrap();

    // Layer 3: global x agent
    let global_agent_dir = home.path().join("agents");
    std::fs::create_dir_all(&global_agent_dir).unwrap();
    std::fs::write(
        global_agent_dir.join("claude-code.toml"),
        r#"
[cache_ttl.models]
"gemini/helium" = "100s"
"#,
    )
    .unwrap();

    // Layer 4: project
    let proj_ember = proj.path().join(".ember");
    std::fs::create_dir_all(&proj_ember).unwrap();
    std::fs::write(
        proj_ember.join("config.toml"),
        r#"
[project]
name = "demo"
[cache_ttl.models]
"gemini/helium" = "90s"
"#,
    )
    .unwrap();

    // Layer 5: project x agent
    let proj_agent_dir = proj_ember.join("agents");
    std::fs::create_dir_all(&proj_agent_dir).unwrap();
    std::fs::write(
        proj_agent_dir.join("claude-code.toml"),
        r#"
[cache_ttl.models]
"gemini/helium" = "75s"
"#,
    )
    .unwrap();

    // Layer 6: project x model
    let proj_model_dir = proj_ember.join("models");
    std::fs::create_dir_all(&proj_model_dir).unwrap();
    std::fs::write(
        proj_model_dir.join("gemini__helium.toml"),
        r#"
[cache_ttl.models]
"gemini/helium" = "60s"
"#,
    )
    .unwrap();

    let cfg = resolve_config_from_paths(
        home.path(),
        &global_cfg,
        proj.path(),
        "claude-code",
        "gemini/helium",
    )
    .unwrap();
    assert_eq!(cfg.project.name.as_deref(), Some("demo"));
    assert_eq!(cfg.cache_ttl.default, "240s");
    assert_eq!(cfg.cache_ttl.models["gemini/helium"], "60s");
}

#[test]
fn test_validation_rejects_bad_configs() {
    assert!(Config::from_toml_str("[cache_ttl]\ndefault = \"not-a-dur\"").is_err());
    assert!(
        Config::from_toml_str("[compaction]\ntrigger_tokens = 1000\ntarget_tokens = 2000").is_err()
    );
    assert!(Config::from_toml_str(
        "[routing.cache_aware]\nwarm_alternatives = [\"nonexistent/model-xyz\"]"
    )
    .is_err());
    assert!(Config::from_toml_str(
        "[pricing.\"test/bad\"]\ninput = -1.0\ncache_read = 0.1\ncache_create = 0.1\noutput = 1.0"
    )
    .is_err());
    assert!(Config::from_toml_str("[cache_ttl.models]\n\"bad[glob\" = \"60s\"").is_err());
}

#[test]
fn test_config_hot_reload_and_reject_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("default-config.toml");
    std::fs::write(&cfg_path, "[cache_ttl]\ndefault = \"200s\"\n").unwrap();

    let store = ConfigStore::load_global(Some(&cfg_path)).unwrap();
    assert_eq!(store.load().cache_ttl.default, "200s");

    // Valid update reloads atomically
    std::fs::write(&cfg_path, "[cache_ttl]\ndefault = \"90s\"\n").unwrap();
    store.reload().unwrap();
    assert_eq!(store.load().cache_ttl.default, "90s");

    // Invalid update rejected; previous config stays live
    std::fs::write(&cfg_path, "[cache_ttl]\ndefault = \"invalid\"\n").unwrap();
    assert!(store.reload().is_err());
    assert_eq!(store.load().cache_ttl.default, "90s");
}

#[test]
fn test_layer_cache_invalidates_on_mtime_change() {
    let home = tempfile::tempdir().unwrap();
    let proj = tempfile::tempdir().unwrap();
    let proj_ember = proj.path().join(".ember");
    std::fs::create_dir_all(&proj_ember).unwrap();
    let proj_cfg = proj_ember.join("config.toml");
    std::fs::write(
        &proj_cfg,
        "[cache_ttl.models]\n\"gemini/helium\" = \"120s\"\n",
    )
    .unwrap();

    let cache = LayerCache::with_global_home(home.path().to_path_buf());
    let base = Config::default();
    let global = PathBuf::from("/tmp/ember-nonexistent-global.toml");

    let c1 = cache.resolve(&base, &global, proj.path(), "default", "gemini/helium");
    assert_eq!(c1.cache_ttl.models["gemini/helium"], "120s");

    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(
        &proj_cfg,
        "[cache_ttl.models]\n\"gemini/helium\" = \"45s\"\n",
    )
    .unwrap();
    let c2 = cache.resolve(&base, &global, proj.path(), "default", "gemini/helium");
    assert_eq!(c2.cache_ttl.models["gemini/helium"], "45s");
}

#[tokio::test]
async fn request_uses_compiled_config_and_refreshes_changed_layers() {
    use std::sync::Arc;

    let global = tempfile::tempdir().unwrap();
    let config_path = global.path().join("default-config.toml");
    std::fs::write(&config_path, "[cache_ttl]\ndefault = \"200s\"\n").unwrap();
    let store = ConfigStore::load_global(Some(&config_path)).unwrap();
    let project = tempfile::tempdir().unwrap();
    let project_config = project.path().join(".ember/config.toml");
    std::fs::create_dir(project_config.parent().unwrap()).unwrap();
    std::fs::write(
        &project_config,
        "[cache_ttl.models]\n\"openai/gpt-4o\" = \"33s\"\n",
    )
    .unwrap();
    let first = store
        .resolve_request(project.path(), "agent", "openai/gpt-4o")
        .await;
    assert_eq!(
        first.ttl.for_model("openai/gpt-4o"),
        Duration::from_secs(33)
    );
    assert_eq!(first.ttl.default_ttl(), Duration::from_secs(200));
    std::fs::write(
        &project_config,
        "[cache_ttl.models]\n\"openai/gpt-4o\" = \"34s\"\n",
    )
    .unwrap();
    assert!(Arc::ptr_eq(
        &first,
        &store
            .resolve_request(project.path(), "agent", "openai/gpt-4o")
            .await
    ));

    let refreshed = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let settings = store
                .resolve_request(project.path(), "agent", "openai/gpt-4o")
                .await;
            if settings.ttl.for_model("openai/gpt-4o") == Duration::from_secs(34) {
                break settings;
            }
        }
    })
    .await
    .unwrap();
    assert!(!Arc::ptr_eq(&first, &refreshed));

    std::fs::write(&config_path, "[cache_ttl]\ndefault = \"invalid\"\n").unwrap();
    assert!(store.reload().is_err());
    let settings = store
        .resolve_request(project.path(), "agent", "openai/gpt-4o")
        .await;
    assert_eq!(settings.ttl.default_ttl(), Duration::from_secs(200));
}
