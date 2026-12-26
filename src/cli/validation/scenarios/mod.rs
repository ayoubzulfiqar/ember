pub mod anthropic_cache_ttl;
pub mod claude_code_session;
pub mod compaction_trigger;
pub mod cross_project_isolation;
pub mod gemini_cache_ttl;
pub mod gemini_cli_session;
pub mod keepalive_anthropic;

use crate::cli::validation::types::ValidationScenario;

pub fn all() -> Vec<ValidationScenario> {
    vec![
        anthropic_cache_ttl::build(),
        gemini_cache_ttl::build(),
        claude_code_session::build(),
        gemini_cli_session::build(),
        cross_project_isolation::build(),
        compaction_trigger::build(),
        keepalive_anthropic::build(),
    ]
}

pub fn find(id: &str) -> Option<ValidationScenario> {
    all().into_iter().find(|s| s.id == id)
}
