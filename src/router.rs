use crate::config::RoutingConfig;
use crate::session::state::CachedSession;
use crate::ttl::TtlRegistry;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteDecision {
    KeepWarm {
        model: String,
        reason: &'static str,
    },
    SwitchCold {
        from: String,
        to: String,
        reason: &'static str,
    },
    PassThrough {
        reason: &'static str,
    },
}

impl RouteDecision {
    pub fn as_decision_str(&self) -> &'static str {
        match self {
            RouteDecision::KeepWarm { .. } => "stay",
            RouteDecision::SwitchCold { .. } => "switch",
            RouteDecision::PassThrough { .. } => "pass_through",
        }
    }

    pub fn prediction_str(&self) -> &'static str {
        match self {
            RouteDecision::KeepWarm { .. } => "warm",
            RouteDecision::SwitchCold { .. } => "cold",
            RouteDecision::PassThrough { reason } if *reason == "first_turn" => "first_turn",
            RouteDecision::PassThrough { reason } if *reason == "no_cold_tier" => "cold",
            RouteDecision::PassThrough { .. } => "warm",
        }
    }

    pub fn reason(&self) -> &'static str {
        match self {
            RouteDecision::KeepWarm { reason, .. }
            | RouteDecision::SwitchCold { reason, .. }
            | RouteDecision::PassThrough { reason } => reason,
        }
    }

    pub fn model_to_use<'a>(&'a self, requested: &'a str) -> &'a str {
        match self {
            RouteDecision::KeepWarm { model, .. } => model.as_str(),
            RouteDecision::SwitchCold { to, .. } => to.as_str(),
            RouteDecision::PassThrough { .. } => requested,
        }
    }
}

/// Pure, lock-free cache-aware routing decision (< 500ns).
pub fn decide(
    cfg: &RoutingConfig,
    ttl: &TtlRegistry,
    session: Option<&CachedSession>,
    requested_model: &str,
    now_unix_nanos: u64,
) -> RouteDecision {
    decide_compatible(cfg, ttl, session, requested_model, now_unix_nanos, |_| true)
}

pub(crate) fn decide_compatible(
    cfg: &RoutingConfig,
    ttl: &TtlRegistry,
    session: Option<&CachedSession>,
    requested_model: &str,
    now_unix_nanos: u64,
    compatible: impl Fn(&str) -> bool,
) -> RouteDecision {
    if cfg.strategy == "pass_through" {
        return RouteDecision::PassThrough {
            reason: "routing_disabled",
        };
    }
    let Some(session) = session else {
        return RouteDecision::PassThrough {
            reason: "first_turn",
        };
    };
    if session.turn_count() == 0 {
        return RouteDecision::PassThrough {
            reason: "first_turn",
        };
    }

    let last_nanos = session.last_turn_at_nanos();
    let gap = Duration::from_nanos(now_unix_nanos.saturating_sub(last_nanos));

    if !ttl.is_enabled() {
        return RouteDecision::PassThrough {
            reason: "ttl_disabled",
        };
    }

    let last_model = session.last_model().filter(|model| compatible(model));
    let model_ttl = ttl.for_model(last_model.as_deref().unwrap_or(requested_model));
    let warm_until = session
        .warm_until
        .load(std::sync::atomic::Ordering::Relaxed);
    let warm = if warm_until > 0 && last_model.is_some() {
        now_unix_nanos <= warm_until
    } else {
        gap <= model_ttl
    };
    if warm {
        let model = if cfg.cache_aware.keep_warm {
            last_model
                .map(|m| m.to_string())
                .unwrap_or_else(|| requested_model.to_string())
        } else {
            requested_model.to_string()
        };
        return RouteDecision::KeepWarm {
            model,
            reason: "cache_warm",
        };
    }

    // Cache is cold: route to the first configured cold-tier candidate.
    if let Some(candidate) = cfg
        .cache_aware
        .cold_tier_order
        .iter()
        .find(|model| compatible(model))
    {
        return RouteDecision::SwitchCold {
            from: requested_model.to_string(),
            to: candidate.clone(),
            reason: "cache_cold",
        };
    }

    RouteDecision::PassThrough {
        reason: "no_cold_tier",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CacheAwareConfig, CacheTtlConfig};
    use crate::session::key::SessionKey;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn test_ttl() -> TtlRegistry {
        let mut models = BTreeMap::new();
        models.insert("gemini/helium".into(), "120s".into());
        models.insert("gemini/hydrogen".into(), "300s".into());
        TtlRegistry::from_config(&CacheTtlConfig {
            enabled: true,
            default: "300s".into(),
            models,
        })
    }

    fn test_routing(cold_tier: Vec<&str>) -> RoutingConfig {
        RoutingConfig {
            strategy: "cache_aware".into(),
            cache_aware: CacheAwareConfig {
                cold_tier_order: cold_tier.into_iter().map(String::from).collect(),
                keep_warm: true,
            },
        }
    }

    fn make_session(last_nanos: u64, last_model: &str, turns: u32) -> CachedSession {
        let key = SessionKey::new("aaaaaaaaaaaaaaaa", "claude-code", "bbbbbbbbbbbbbbbb");
        let s = CachedSession::new(key, last_nanos);
        s.set_last_model(Arc::from(last_model));
        s.set_turn_count(turns);
        s
    }

    #[test]
    fn test_first_turn_no_session() {
        let d = decide(
            &test_routing(vec!["gemini/hydrogen"]),
            &test_ttl(),
            None,
            "gemini/helium",
            1_000_000_000,
        );
        assert_eq!(
            d,
            RouteDecision::PassThrough {
                reason: "first_turn"
            }
        );
        assert_eq!(d.prediction_str(), "first_turn");
    }

    #[test]
    fn test_first_turn_zero_turn_session() {
        let s = make_session(100, "gemini/helium", 0);
        let d = decide(
            &test_routing(vec!["gemini/hydrogen"]),
            &test_ttl(),
            Some(&s),
            "gemini/helium",
            200,
        );
        assert_eq!(
            d,
            RouteDecision::PassThrough {
                reason: "first_turn"
            }
        );
    }

    #[test]
    fn test_warm_stays_on_last_model() {
        let base = 1_000_000_000_000u64;
        let s = make_session(base, "gemini/neon", 2);
        let now = base + Duration::from_secs(60).as_nanos() as u64;
        let d = decide(
            &test_routing(vec!["gemini/hydrogen"]),
            &test_ttl(),
            Some(&s),
            "gemini/helium",
            now,
        );
        assert_eq!(
            d,
            RouteDecision::KeepWarm {
                model: "gemini/neon".into(),
                reason: "cache_warm"
            }
        );
        assert_eq!(d.as_decision_str(), "stay");
        assert_eq!(d.prediction_str(), "warm");
    }

    #[test]
    fn test_warm_at_exact_ttl_boundary() {
        let base = 1_000_000_000_000u64;
        let s = make_session(base, "gemini/helium", 1);
        let now = base + Duration::from_secs(120).as_nanos() as u64;
        let d = decide(
            &test_routing(vec!["gemini/hydrogen"]),
            &test_ttl(),
            Some(&s),
            "gemini/helium",
            now,
        );
        assert!(matches!(d, RouteDecision::KeepWarm { .. }));
    }

    #[test]
    fn test_cold_switches_to_first_tier() {
        let base = 1_000_000_000_000u64;
        let s = make_session(base, "gemini/helium", 3);
        let now = base + Duration::from_secs(180).as_nanos() as u64;
        let d = decide(
            &test_routing(vec!["gemini/hydrogen", "gemini/helium"]),
            &test_ttl(),
            Some(&s),
            "gemini/helium",
            now,
        );
        assert_eq!(
            d,
            RouteDecision::SwitchCold {
                from: "gemini/helium".into(),
                to: "gemini/hydrogen".into(),
                reason: "cache_cold"
            }
        );
        assert_eq!(d.as_decision_str(), "switch");
        assert_eq!(d.prediction_str(), "cold");
    }

    #[test]
    fn test_cold_with_empty_tier_passes_through() {
        let base = 1_000_000_000_000u64;
        let s = make_session(base, "gemini/helium", 2);
        let now = base + Duration::from_secs(200).as_nanos() as u64;
        let d = decide(
            &test_routing(vec![]),
            &test_ttl(),
            Some(&s),
            "gemini/helium",
            now,
        );
        assert_eq!(
            d,
            RouteDecision::PassThrough {
                reason: "no_cold_tier"
            }
        );
        assert_eq!(d.prediction_str(), "cold");
    }

    #[test]
    fn test_keep_warm_false_uses_requested_model() {
        let base = 1_000_000_000_000u64;
        let s = make_session(base, "gemini/neon", 2);
        let now = base + Duration::from_secs(30).as_nanos() as u64;
        let mut cfg = test_routing(vec!["gemini/hydrogen"]);
        cfg.cache_aware.keep_warm = false;
        let d = decide(&cfg, &test_ttl(), Some(&s), "gemini/helium", now);
        assert_eq!(
            d,
            RouteDecision::KeepWarm {
                model: "gemini/helium".into(),
                reason: "cache_warm"
            }
        );
    }
}
