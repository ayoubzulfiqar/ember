use crate::cli::validation::types::{
    CaptureSpec, ProviderKind, SuccessCriterion, ValidationScenario, ValidationStep, WaitCondition,
};

pub fn build() -> ValidationScenario {
    ValidationScenario {
        id: "gemini-cache-ttl".into(),
        name: "Gemini Prompt-Cache TTL".into(),
        description:
            "Verify Gemini's prompt cache TTL is detected by ember and compare pause buckets."
                .into(),
        provider: ProviderKind::Gemini,
        estimated_minutes: 15,
        prerequisites: vec![
            "GEMINI_API_KEY set in your client environment".into(),
            "ember daemon running on 127.0.0.1:8080".into(),
            "Model pricing configured in ~/.ember/default-config.toml".into(),
        ],
        steps: vec![
            ValidationStep {
                title: "Turn 1 — initial turn".into(),
                instruction:
                    "In your Gemini client (or curl), send: \"What is the capital of France?\""
                        .into(),
                wait_for: WaitCondition::WaitForTurn { count: 1 },
                expected: Some(
                    "Session created; promptTokenCount subtracted by cachedContentTokenCount."
                        .into(),
                ),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: false,
                    record_prediction: true,
                }),
            },
            ValidationStep {
                title: "Turn 2 — 3min pause (expect cold on Helium)".into(),
                instruction: "Wait 3 minutes, then send: \"What about Germany?\"".into(),
                wait_for: WaitCondition::WaitForMinutes { minutes: 3 },
                expected: Some("Prediction: cold (TTL=120s on Helium, pause≈180s).".into()),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: true,
                    record_prediction: true,
                }),
            },
            ValidationStep {
                title: "Turn 3 — 90s pause (expect warm)".into(),
                instruction: "Wait 90 seconds, then send another follow-up on the same session."
                    .into(),
                wait_for: WaitCondition::WaitForMinutes { minutes: 2 },
                expected: Some("Prediction: warm.".into()),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: true,
                    record_prediction: true,
                }),
            },
            ValidationStep {
                title: "Turn 4 — 5min pause (expect cold)".into(),
                instruction: "Wait 5 minutes, then send a follow-up on the same session.".into(),
                wait_for: WaitCondition::WaitForMinutes { minutes: 5 },
                expected: Some("Prediction: cold.".into()),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: true,
                    record_prediction: true,
                }),
            },
            ValidationStep {
                title: "Turn 5 — 45s pause (expect warm)".into(),
                instruction: "Wait 45 seconds, then send a final follow-up.".into(),
                wait_for: WaitCondition::WaitForMinutes { minutes: 1 },
                expected: Some("Prediction: warm.".into()),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: true,
                    record_prediction: true,
                }),
            },
        ],
        success_criteria: vec![
            SuccessCriterion {
                description: "Ember tracks pause durations across all 5 turns on one session"
                    .into(),
                check_key: "single_session_5_turns".into(),
            },
            SuccessCriterion {
                description: "Pause-bucket attribution reflects warm vs cold predictions".into(),
                check_key: "ttl_prediction_match".into(),
            },
        ],
    }
}
