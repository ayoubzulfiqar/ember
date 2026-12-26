use crate::cli::validation::types::{
    ProviderKind, SuccessCriterion, ValidationScenario, ValidationStep, WaitCondition,
};

pub fn build() -> ValidationScenario {
    ValidationScenario {
        id: "claude-code-session".into(),
        name: "Claude Code Header & Session Stability".into(),
        description: "Verify Claude Code sends headers ember reads and session derivation stays stable across turns.".into(),
        provider: ProviderKind::Anthropic,
        estimated_minutes: 5,
        prerequisites: vec![
            "Claude Code installed".into(),
            ".ember/config.toml exists in current project".into(),
            ".claude/settings.local.json has ANTHROPIC_BASE_URL=http://127.0.0.1:8080".into(),
        ],
        steps: vec![
            ValidationStep {
                title: "Send 3 turns in Claude Code".into(),
                instruction: "Open Claude Code in this project and send: (1) \"hello\", (2) \"what file am I in?\", (3) \"list files in the current directory\".".into(),
                wait_for: WaitCondition::WaitForTurn { count: 3 },
                expected: Some("All 3 requests carry agent=claude-code, matching project_hash, and identical session ID.".into()),
                capture: None,
            },
        ],
        success_criteria: vec![
            SuccessCriterion {
                description: "3/3 requests have agent=claude-code".into(),
                check_key: "agent_header_ok".into(),
            },
            SuccessCriterion {
                description: "3/3 requests share a single project_hash".into(),
                check_key: "project_header_ok".into(),
            },
            SuccessCriterion {
                description: "3/3 requests share the same session ID (no fragmentation)".into(),
                check_key: "session_stable".into(),
            },
        ],
    }
}
