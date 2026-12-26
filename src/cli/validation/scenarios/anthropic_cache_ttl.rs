use crate::cli::validation::types::{
    CaptureSpec, ProviderKind, SuccessCriterion, ValidationScenario, ValidationStep, WaitCondition,
};

pub fn build() -> ValidationScenario {
    ValidationScenario {
        id: "anthropic-cache-ttl".into(),
        name: "Anthropic Prompt-Cache TTL".into(),
        description: "Verify Anthropic prompt caching works through ember and measure TTL.".into(),
        provider: ProviderKind::Anthropic,
        estimated_minutes: 10,
        prerequisites: vec![
            "ANTHROPIC_API_KEY set in your client environment".into(),
            "ember daemon running on configured bind address".into(),
            "Model pricing configured in ~/.ember/default-config.toml".into(),
        ],
        steps: vec![
            ValidationStep {
                title: "Turn 1 — warm cache baseline".into(),
                instruction: "Send a message with a large shared prefix (e.g. a repo file).".into(),
                wait_for: WaitCondition::WaitForTurn { count: 1 },
                expected: Some(
                    "Session created; cache_create_tokens or input_tokens recorded.".into(),
                ),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: false,
                    record_prediction: true,
                }),
            },
            ValidationStep {
                title: "Turn 2 — short pause (45s, expect warm)".into(),
                instruction: "Wait 45 seconds, then send a follow-up on the same session.".into(),
                wait_for: WaitCondition::WaitForMinutes { minutes: 1 },
                expected: Some("Prediction: warm; cache_read_tokens > 0.".into()),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: true,
                    record_prediction: true,
                }),
            },
            ValidationStep {
                title: "Turn 3 — past TTL (6m, expect cold)".into(),
                instruction: "Wait 6 minutes, then send another follow-up on the same session."
                    .into(),
                wait_for: WaitCondition::WaitForMinutes { minutes: 6 },
                expected: Some("Prediction: cold; cold_miss_usd > 0 if cache expired.".into()),
                capture: Some(CaptureSpec {
                    record_tokens: true,
                    record_pause: true,
                    record_prediction: true,
                }),
            },
        ],
        success_criteria: vec![
            SuccessCriterion {
                description: "At least 1 warm turn recorded with cache_read_tokens > 0".into(),
                check_key: "has_warm_hit".into(),
            },
            SuccessCriterion {
                description: "Predictions match pause vs configured TTL".into(),
                check_key: "ttl_prediction_match".into(),
            },
        ],
    }
}
