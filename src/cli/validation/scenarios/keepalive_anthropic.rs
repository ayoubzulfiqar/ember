use crate::cli::validation::types::{
    ProviderKind, SuccessCriterion, ValidationScenario, ValidationStep, WaitCondition,
};

pub fn build() -> ValidationScenario {
    ValidationScenario {
        id: "keepalive-anthropic".into(),
        name: "Anthropic Cache Keepalive".into(),
        description:
            "Verify keepalive pings keep Anthropic's prompt cache warm during idle pauses.".into(),
        provider: ProviderKind::Anthropic,
        estimated_minutes: 6,
        prerequisites: vec![
            "keepalive.enabled = true in config".into(),
            "Anthropic provider reachable".into(),
            "The request has an explicit Anthropic cache breakpoint or top-level cache control"
                .into(),
            "Session with >= keepalive.min_session_tokens (default 50K)".into(),
        ],
        steps: vec![
            ValidationStep {
                title: "Establish >=50K-token warm cache".into(),
                instruction: "Send a request with >=50K context tokens to Anthropic through ember."
                    .into(),
                wait_for: WaitCondition::WaitForTurn { count: 1 },
                expected: Some("Keepalive task scheduled (check ember keepalive status).".into()),
                capture: None,
            },
            ValidationStep {
                title: "Idle across keepalive windows".into(),
                instruction:
                    "Wait 5 minutes (3 pings at 90s intervals) without sending any request.".into(),
                wait_for: WaitCondition::WaitForMinutes { minutes: 5 },
                expected: Some("keepalives table records pings with hit=1 and tiny cost.".into()),
                capture: None,
            },
            ValidationStep {
                title: "Send next turn and verify warm cache".into(),
                instruction: "Send \"continue\" on the same session.".into(),
                wait_for: WaitCondition::WaitForTurn { count: 1 },
                expected: Some(
                    "cache_read_tokens > 0 (cache stayed warm across idle window).".into(),
                ),
                capture: None,
            },
        ],
        success_criteria: vec![
            SuccessCriterion {
                description: "Keepalive pings recorded during idle period".into(),
                check_key: "keepalive_pings_sent".into(),
            },
            SuccessCriterion {
                description: "Following turn hits warm cache (cache_read_tokens > 0)".into(),
                check_key: "post_idle_cache_hit".into(),
            },
        ],
    }
}
