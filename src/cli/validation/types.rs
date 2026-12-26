use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Anthropic,
    Gemini,
    OpenAi,
    Any,
}

impl ProviderKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Gemini => "gemini",
            ProviderKind::OpenAi => "openai",
            ProviderKind::Any => "any",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WaitCondition {
    WaitForTurn { count: usize },
    WaitForUserConfirm,
    WaitForMinutes { minutes: u64 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureSpec {
    pub record_tokens: bool,
    pub record_pause: bool,
    pub record_prediction: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationStep {
    pub title: String,
    pub instruction: String,
    pub wait_for: WaitCondition,
    #[serde(default)]
    pub expected: Option<String>,
    #[serde(default)]
    pub capture: Option<CaptureSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuccessCriterion {
    pub description: String,
    pub check_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationScenario {
    pub id: String,
    pub name: String,
    pub description: String,
    pub provider: ProviderKind,
    pub estimated_minutes: u32,
    pub prerequisites: Vec<String>,
    pub steps: Vec<ValidationStep>,
    pub success_criteria: Vec<SuccessCriterion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepObservation {
    pub step_index: usize,
    pub title: String,
    pub status: String, // "passed" | "warn" | "failed" | "skipped"
    pub notes: String,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationRun {
    pub run_id: String,
    pub scenario_id: String,
    pub provider: Option<String>,
    pub started_at_ms: i64,
    pub completed_at_ms: Option<i64>,
    pub status: String, // "running" | "pass" | "pass_with_warning" | "fail"
    pub summary: String,
    pub observations: Vec<StepObservation>,
    #[serde(default)]
    pub details: serde_json::Value,
}
