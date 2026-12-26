use crate::config::CacheTtlConfig;
use crate::util::parse_duration;
use globset::{Glob, GlobMatcher};
use std::time::Duration;

pub struct TtlRegistry {
    enabled: bool,
    default: Duration,
    /// Sorted by pattern length descending so more specific patterns win.
    patterns: Vec<(String, GlobMatcher, Duration)>,
}

impl TtlRegistry {
    pub fn from_config(cfg: &CacheTtlConfig) -> Self {
        let default = parse_duration(&cfg.default).unwrap_or(Duration::from_secs(300));
        let mut patterns = Vec::with_capacity(cfg.models.len());
        for (pat, dur_str) in &cfg.models {
            if let (Ok(glob), Ok(dur)) = (Glob::new(pat), parse_duration(dur_str)) {
                patterns.push((pat.clone(), glob.compile_matcher(), dur));
            }
        }
        // Longer / exact patterns beat shorter wildcards.
        patterns.sort_by(|a, b| {
            let a_exact = !a.0.contains('*') && !a.0.contains('?');
            let b_exact = !b.0.contains('*') && !b.0.contains('?');
            b_exact
                .cmp(&a_exact)
                .then_with(|| b.0.len().cmp(&a.0.len()))
                .then_with(|| a.0.cmp(&b.0))
        });
        Self {
            enabled: cfg.enabled,
            default,
            patterns,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn default_ttl(&self) -> Duration {
        self.default
    }

    /// Return the configured TTL for `model` (< 200ns typical).
    pub fn for_model(&self, model: &str) -> Duration {
        for (_pat, matcher, dur) in &self.patterns {
            if matcher.is_match(model) {
                return *dur;
            }
        }
        self.default
    }

    /// Return all pattern entries for display / API inspection.
    pub fn entries(&self) -> Vec<(String, Duration)> {
        self.patterns
            .iter()
            .map(|(pat, _, dur)| (pat.clone(), *dur))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn test_ttl_matching_and_specificity() {
        let mut models = BTreeMap::new();
        models.insert("gemini/helium".into(), "120s".into());
        models.insert("anthropic/*".into(), "600s".into());
        models.insert("anthropic/claude-sonnet-*".into(), "300s".into());
        models.insert("anthropic/claude-sonnet-4-5".into(), "180s".into());

        let reg = TtlRegistry::from_config(&CacheTtlConfig {
            enabled: true,
            default: "240s".into(),
            models,
        });

        assert_eq!(reg.for_model("gemini/helium"), Duration::from_secs(120));
        assert_eq!(
            reg.for_model("anthropic/claude-sonnet-4-5"),
            Duration::from_secs(180)
        );
        assert_eq!(
            reg.for_model("anthropic/claude-sonnet-3-7"),
            Duration::from_secs(300)
        );
        assert_eq!(
            reg.for_model("anthropic/claude-haiku-3"),
            Duration::from_secs(600)
        );
        assert_eq!(
            reg.for_model("openai/gpt-4o-mini"),
            Duration::from_secs(240)
        );
    }
}
