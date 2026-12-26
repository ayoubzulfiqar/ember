use crate::cli::validation::types::{
    ProviderKind, SuccessCriterion, ValidationScenario, ValidationStep, WaitCondition,
};

pub fn build() -> ValidationScenario {
    ValidationScenario {
        id: "compaction-trigger".into(),
        name: "Context Compaction Trigger".into(),
        description: "Verify compaction fires when a session crosses compaction.trigger_tokens (default 80K).".into(),
        provider: ProviderKind::Any,
        estimated_minutes: 10,
        prerequisites: vec![
            "compaction.enabled = true in config (or project override)".into(),
            "ember daemon running".into(),
        ],
        steps: vec![
            ValidationStep {
                title: "Grow session past trigger_tokens".into(),
                instruction: "Send enough turns/context to exceed compaction.trigger_tokens (e.g. 85K+ tokens).".into(),
                wait_for: WaitCondition::WaitForTurn { count: 3 },
                expected: Some("Session context exceeds trigger_tokens.".into()),
                capture: None,
            },
            ValidationStep {
                title: "Trigger compaction on next turn".into(),
                instruction: "Send one more turn on the same session.".into(),
                wait_for: WaitCondition::WaitForTurn { count: 1 },
                expected: Some("Response carries X-Ember-Compacted: true and compactions table logs before/after/cost.".into()),
                capture: None,
            },
        ],
        success_criteria: vec![
            SuccessCriterion {
                description: "At least 1 compaction row recorded with tokens_after < tokens_before".into(),
                check_key: "compaction_recorded".into(),
            },
        ],
    }
}
