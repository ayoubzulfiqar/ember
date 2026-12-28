use axum::http::HeaderMap;

pub const X_EMBER_PROJECT: &str = "x-ember-project";
pub const X_EMBER_AGENT: &str = "x-ember-agent";
pub const X_EMBER_SESSION: &str = "x-ember-session";
pub const X_EMBER_CONVERSATION_ID: &str = "x-ember-conversation-id";
pub const X_EMBER_CONFIG: &str = "x-ember-config";
pub const X_EMBER_PROVIDER: &str = "x-ember-provider";
pub const X_EMBER_PROJECT_HASH: &str = "x-ember-project-hash";
pub const X_EMBER_PREDICTION: &str = "x-ember-prediction";
pub const X_EMBER_ROUTE_DECISION: &str = "x-ember-route-decision";
pub const X_EMBER_MODEL: &str = "x-ember-model";
pub const X_EMBER_COMPACTED: &str = "x-ember-compacted";
pub const X_EMBER_NO_COMPACT: &str = "x-ember-no-compact";
pub const X_EMBER_NO_ROUTE: &str = "x-ember-no-route";
pub const X_EMBER_NO_KEEPALIVE: &str = "x-ember-no-keepalive";
pub const X_EMBER_COST_USD: &str = "x-ember-cost-usd";
pub const X_EMBER_COLD_MISS_USD: &str = "x-ember-cold-miss-usd";
pub const X_EMBER_RESPONSE_CACHE: &str = "x-ember-response-cache";
pub const X_EMBER_NEXT_PAUSE_PREDICTION: &str = "x-ember-next-pause-prediction";
pub const X_EMBER_PARENT_SESSION: &str = "x-ember-parent-session";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CombinedEmberConfig {
    pub project: Option<String>,
    pub agent: Option<String>,
    pub session: Option<String>,
}

/// Parse combined header format: `project=<path>;agent=<name>;session=<id>`.
pub fn parse_combined_config(raw: &str) -> CombinedEmberConfig {
    let mut out = CombinedEmberConfig::default();
    for part in raw.split(';') {
        let trimmed = part.trim();
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "project" => out.project = Some(val.to_string()),
            "agent" => out.agent = Some(val.to_string()),
            "session" | "conversation_id" => out.session = Some(val.to_string()),
            _ => {}
        }
    }
    out
}

/// Case-insensitive header lookup (matches lowercase, mixed-case, or uppercase keys).
pub fn get_header_ci<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
        return Some(v);
    }
    headers.iter().find_map(|(k, v)| {
        if k.as_str().eq_ignore_ascii_case(name) {
            v.to_str().ok()
        } else {
            None
        }
    })
}

/// Copy rate-limit headers (`x-ratelimit-*`, `retry-after`) from upstream to outbound response.
pub fn copy_rate_limit_headers(
    upstream: &HeaderMap,
    mut resp: axum::http::response::Builder,
) -> axum::http::response::Builder {
    for (name, val) in upstream.iter() {
        let lower = name.as_str().to_ascii_lowercase();
        if lower.starts_with("x-ratelimit-")
            || lower.starts_with("anthropic-ratelimit-")
            || lower == "retry-after"
        {
            resp = resp.header(name, val);
        }
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderName, HeaderValue};

    #[test]
    fn test_case_insensitive_header_lookup() {
        for key in ["x-ember-project", "X-Ember-Project", "X-EMBER-PROJECT"] {
            let mut h = HeaderMap::new();
            let name = HeaderName::from_bytes(key.as_bytes()).unwrap();
            h.insert(name, HeaderValue::from_static("/tmp/demo"));
            assert_eq!(get_header_ci(&h, X_EMBER_PROJECT), Some("/tmp/demo"));
        }
    }

    #[test]
    fn test_parse_combined_config_header() {
        let parsed =
            parse_combined_config("project=/Users/me/app; agent=claude-code; session=sess_123");
        assert_eq!(parsed.project.as_deref(), Some("/Users/me/app"));
        assert_eq!(parsed.agent.as_deref(), Some("claude-code"));
        assert_eq!(parsed.session.as_deref(), Some("sess_123"));

        let partial = parse_combined_config("project=/work/repo;unknown=foo;agent=codex-cli");
        assert_eq!(partial.project.as_deref(), Some("/work/repo"));
        assert_eq!(partial.agent.as_deref(), Some("codex-cli"));
        assert_eq!(partial.session, None);
    }
}
