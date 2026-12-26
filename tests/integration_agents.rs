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
        .contains("X-Ember-Session:"));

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
    assert_eq!(codex_rep.action, "created");
    let codex_content = std::fs::read_to_string(codex_rep.path.as_ref().unwrap()).unwrap();
    assert!(codex_content.contains("managed by ember"));
    assert!(codex_content.contains("X-Ember-Agent"));

    let oc_rep = configure_agent("opencode", proj.path(), "http://127.0.0.1:8080", false).unwrap();
    assert_eq!(oc_rep.action, "created");
    let oc_content = std::fs::read_to_string(oc_rep.path.as_ref().unwrap()).unwrap();
    assert!(oc_content.contains("opencode"));

    let restored = restore_all_backups(proj.path()).unwrap();
    assert!(restored.len() >= 2);
    assert!(!codex_rep.path.unwrap().exists());
    assert!(!oc_rep.path.unwrap().exists());
}
