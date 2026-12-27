use ember::agents::configure::{backup_path_for, configure_agent, restore_all_backups};

#[test]
fn test_claude_code_dry_run_configure_and_restore() {
    let proj = tempfile::tempdir().unwrap();
    let claude_dir = proj.path().join(".claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let settings_path = claude_dir.join("settings.local.json");
    let original = r#"{"permissions":{"allow":["Bash"]}}"#;
    std::fs::write(&settings_path, original).unwrap();

    // Dry run does not modify file
    let dry = configure_agent("claude-code", proj.path(), "http://127.0.0.1:8080", true).unwrap();
    assert_eq!(dry.action, "dry-run");
    assert!(dry
        .preview
        .as_deref()
        .unwrap()
        .contains("ANTHROPIC_BASE_URL"));
    assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), original);

    // Real configure merges without clobbering existing keys and creates backup
    let rep = configure_agent("claude-code", proj.path(), "http://127.0.0.1:8080", false).unwrap();
    assert_eq!(rep.action, "updated");
    let bak = backup_path_for(&settings_path);
    assert!(bak.exists());
    let updated: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(updated["permissions"]["allow"][0], "Bash");
    assert_eq!(
        updated["env"]["ANTHROPIC_BASE_URL"],
        "http://127.0.0.1:8080"
    );
    assert!(updated["env"]["ANTHROPIC_CUSTOM_HEADERS"]
        .as_str()
        .unwrap()
        .contains("X-Ember-Agent: claude-code"));

    // Restore brings back exact original content and removes backup
    let restored = restore_all_backups(proj.path()).unwrap();
    assert!(restored
        .iter()
        .any(|r| r.agent == "claude-code" && r.action == "restored"));
    assert!(!bak.exists());
    assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), original);
}

#[test]
fn test_codex_and_opencode_configure_and_restore() {
    let proj = tempfile::tempdir().unwrap();

    let codex_rep =
        configure_agent("codex-cli", proj.path(), "http://127.0.0.1:8080", false).unwrap();
    assert_eq!(codex_rep.action, "wrap");
    assert!(!proj.path().join(".codex/config.toml").exists());

    let oc_rep = configure_agent("opencode", proj.path(), "http://127.0.0.1:8080", false).unwrap();
    assert_eq!(oc_rep.action, "created");
    let oc_content = std::fs::read_to_string(oc_rep.path.as_ref().unwrap()).unwrap();
    assert!(oc_content.contains("opencode"));

    let restored = restore_all_backups(proj.path()).unwrap();
    assert_eq!(restored.len(), 1);
    assert!(!oc_rep.path.unwrap().exists());
}

#[test]
fn disable_preserves_unmanaged_and_later_user_settings() {
    use ember::agents::configure::disable_agent;
    use serde_json::{json, Value};

    let project = tempfile::tempdir().unwrap();
    let settings = project.path().join(".claude/settings.local.json");
    std::fs::create_dir(settings.parent().unwrap()).unwrap();
    let original =
        json!({"env": {"ANTHROPIC_BASE_URL": "https://original.invalid", "KEEP": "original"}});
    std::fs::write(&settings, original.to_string()).unwrap();

    assert_eq!(
        disable_agent("claude-code", project.path()).unwrap().action,
        "none"
    );
    assert_eq!(
        std::fs::read_to_string(&settings).unwrap(),
        original.to_string()
    );

    configure_agent(
        "claude-code",
        project.path(),
        "http://127.0.0.1:8080",
        false,
    )
    .unwrap();
    let mut edited: Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    edited["env"]["KEEP"] = json!("new");
    edited["permissions"] = json!({"allow": ["Read"]});
    std::fs::write(&settings, edited.to_string()).unwrap();
    configure_agent(
        "claude-code",
        project.path(),
        "http://127.0.0.1:9000",
        false,
    )
    .unwrap();

    assert_eq!(
        disable_agent("claude-code", project.path()).unwrap().action,
        "restored"
    );
    let restored: Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(
        restored,
        json!({"env": {"ANTHROPIC_BASE_URL": "https://original.invalid", "KEEP": "new"}, "permissions": {"allow": ["Read"]}})
    );
    assert_eq!(
        disable_agent("claude-code", project.path()).unwrap().action,
        "none"
    );
}

#[test]
fn disable_preserves_edits_to_an_ember_created_toml_file() {
    use ember::agents::configure::disable_agent;

    let project = tempfile::tempdir().unwrap();
    let manifest = toml::from_str(
        r#"
[agent]
name = "codex-cli"
binary = "codex"
[config]
scope = "project"
path = ".codex/config.toml"
format = "toml"
[config.entries]
base_url = "${PROXY_URL}"
"headers.X-Ember-Agent" = "codex-cli"
"#,
    )
    .unwrap();
    let report = ember::agents::manifest::apply_manifest(
        &manifest,
        project.path(),
        "http://127.0.0.1:8080",
        "local",
        false,
    )
    .unwrap();
    let path = report.path.unwrap();
    let mut current: toml::Table =
        toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    current.insert("model".into(), toml::Value::String("chosen-model".into()));
    current.insert(
        "base_url".into(),
        toml::Value::String("https://user.invalid".into()),
    );
    std::fs::write(&path, toml::to_string(&current).unwrap()).unwrap();

    disable_agent("codex-cli", project.path()).unwrap();
    let restored: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(restored["base_url"].as_str(), Some("https://user.invalid"));
    assert_eq!(restored["model"].as_str(), Some("chosen-model"));
    assert!(!restored.contains_key("headers"));
}
