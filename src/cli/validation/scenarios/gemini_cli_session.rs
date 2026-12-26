use crate::cli::validation::types::{
    ProviderKind, SuccessCriterion, ValidationScenario, ValidationStep, WaitCondition,
};

pub fn build() -> ValidationScenario {
    ValidationScenario {
        id: "gemini-cli-session".into(),
        name: "Gemini CLI Header & Session Check".into(),
        description: "Verify Gemini CLI routes through ember with project tracking enabled via EMBER_PROJECT.".into(),
        provider: ProviderKind::Gemini,
        estimated_minutes: 5,
        prerequisites: vec![
            "Gemini CLI installed and configured (~/.gemini/config.toml)".into(),
            "export EMBER_PROJECT=$(pwd) set in your shell".into(),
            "ember daemon running".into(),
        ],
        steps: vec![
            ValidationStep {
                title: "Send 2 turns in Gemini CLI".into(),
                instruction: "Run Gemini CLI in this project and send 2 consecutive prompts.".into(),
                wait_for: WaitCondition::WaitForTurn { count: 2 },
                expected: Some("Both turns appear under this project's hash with provider=gemini.".into()),
                capture: None,
            },
        ],
        success_criteria: vec![
            SuccessCriterion {
                description: "Gemini turns recorded under non-default project_hash".into(),
                check_key: "project_header_ok".into(),
            },
            SuccessCriterion {
                description: "Session remains stable across turns".into(),
                check_key: "session_stable".into(),
            },
        ],
    }
}
