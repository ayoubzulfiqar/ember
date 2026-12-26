use crate::cli::validation::types::{
    ProviderKind, SuccessCriterion, ValidationScenario, ValidationStep, WaitCondition,
};

pub fn build() -> ValidationScenario {
    ValidationScenario {
        id: "cross-project-isolation".into(),
        name: "Cross-Project Session Isolation".into(),
        description:
            "Verify two projects' sessions and cost attributions remain completely independent."
                .into(),
        provider: ProviderKind::Any,
        estimated_minutes: 3,
        prerequisites: vec![
            "ember daemon running".into(),
            "Two project paths (/tmp/ember-test-project-a and /tmp/ember-test-project-b)".into(),
        ],
        steps: vec![
            ValidationStep {
                title: "Project A request".into(),
                instruction: "Send \"hello\" with X-Ember-Project: /tmp/ember-test-project-a."
                    .into(),
                wait_for: WaitCondition::WaitForTurn { count: 1 },
                expected: Some("Distinct project_hash A and session ID A created.".into()),
                capture: None,
            },
            ValidationStep {
                title: "Project B request".into(),
                instruction: "Send \"hello\" with X-Ember-Project: /tmp/ember-test-project-b."
                    .into(),
                wait_for: WaitCondition::WaitForTurn { count: 1 },
                expected: Some(
                    "Distinct project_hash B and session ID B created (no cross-contamination)."
                        .into(),
                ),
                capture: None,
            },
        ],
        success_criteria: vec![SuccessCriterion {
            description: "Session IDs and project hashes differ across projects".into(),
            check_key: "projects_isolated".into(),
        }],
    }
}
