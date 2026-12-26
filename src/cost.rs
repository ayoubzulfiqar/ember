use crate::config::PricingEntry;
use crate::providers::usage::Usage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPricing {
    pub input: f64,
    pub cache_read: f64,
    pub cache_create: f64,
    pub output: f64,
    #[serde(default)]
    pub provider_type: Option<String>,
}

impl From<PricingEntry> for ModelPricing {
    fn from(e: PricingEntry) -> Self {
        Self {
            input: e.input,
            cache_read: e.cache_read,
            cache_create: e.cache_create,
            output: e.output,
            provider_type: e.provider_type,
        }
    }
}

impl From<&PricingEntry> for ModelPricing {
    fn from(e: &PricingEntry) -> Self {
        Self {
            input: e.input,
            cache_read: e.cache_read,
            cache_create: e.cache_create,
            output: e.output,
            provider_type: e.provider_type.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct TurnCost {
    pub total_usd: f64,
    pub fresh_usd: f64,
    pub cache_read_usd: f64,
    pub cache_create_usd: f64,
    pub output_usd: f64,
    pub cold_miss_usd: f64,
}

/// Compute per-turn cost in USD given token usage and per-1M-token pricing.
///
/// `cold_miss_usd` represents the excess cost paid on fresh input tokens
/// relative to cache-read pricing: `fresh * (input - cache_read) / 1e6`.
pub fn compute(usage: Usage, p: &ModelPricing) -> TurnCost {
    let fresh = usage.input_tokens as f64;
    let cr = usage.cache_read_tokens as f64;
    let cc = usage.cache_create_tokens as f64;
    let out = usage.output_tokens as f64;

    let fresh_usd = fresh * p.input / 1e6;
    let cr_usd = cr * p.cache_read / 1e6;
    let cc_usd = cc * p.cache_create / 1e6;
    let out_usd = out * p.output / 1e6;

    let total_usd = fresh_usd + cr_usd + cc_usd + out_usd;
    let cold_miss_usd = (fresh * (p.input - p.cache_read) / 1e6).max(0.0);

    TurnCost {
        total_usd,
        fresh_usd,
        cache_read_usd: cr_usd,
        cache_create_usd: cc_usd,
        output_usd: out_usd,
        cold_miss_usd,
    }
}

/// Look up pricing for `model` by exact match, or prefix match (e.g. `claude-sonnet-4-5-20250929`).
pub fn lookup_pricing(table: &BTreeMap<String, PricingEntry>, model: &str) -> Option<ModelPricing> {
    if let Some(entry) = table.get(model) {
        return Some(entry.into());
    }
    // Check bare model name without provider prefix
    let bare = model.split_once('/').map(|(_, b)| b).unwrap_or(model);
    if let Some(entry) = table.get(bare) {
        return Some(entry.into());
    }
    // Longest prefix match (handles dated snapshots like anthropic/claude-sonnet-4-5-20250929)
    let mut best: Option<(&str, &PricingEntry)> = None;
    for (k, v) in table {
        if model.starts_with(k.as_str()) {
            match best {
                Some((bk, _)) if k.len() <= bk.len() => {}
                _ => best = Some((k.as_str(), v)),
            }
        }
    }
    best.map(|(_, v)| v.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "expected {b}, got {a}");
    }

    #[test]
    fn test_compute_all_token_types() {
        let p = ModelPricing {
            input: 3.00,
            cache_read: 0.30,
            cache_create: 3.75,
            output: 15.00,
            provider_type: None,
        };
        let u = Usage {
            input_tokens: 100_000,
            cache_read_tokens: 200_000,
            cache_create_tokens: 50_000,
            output_tokens: 10_000,
        };
        let c = compute(u, &p);
        approx_eq(c.fresh_usd, 0.30);
        approx_eq(c.cache_read_usd, 0.06);
        approx_eq(c.cache_create_usd, 0.1875);
        approx_eq(c.output_usd, 0.15);
        approx_eq(c.total_usd, 0.6975);
        approx_eq(c.cold_miss_usd, 0.27);
    }

    #[test]
    fn test_compute_zero_tokens() {
        let p = ModelPricing {
            input: 1.50,
            cache_read: 0.075,
            cache_create: 1.875,
            output: 7.50,
            provider_type: None,
        };
        let c = compute(Usage::default(), &p);
        approx_eq(c.total_usd, 0.0);
        approx_eq(c.cold_miss_usd, 0.0);
    }

    #[test]
    fn test_compute_large_tokens_helium() {
        let p = ModelPricing {
            input: 1.50,
            cache_read: 0.075,
            cache_create: 1.875,
            output: 7.50,
            provider_type: None,
        };
        let u = Usage {
            input_tokens: 360_000,
            cache_read_tokens: 0,
            cache_create_tokens: 0,
            output_tokens: 2_000,
        };
        let c = compute(u, &p);
        approx_eq(c.fresh_usd, 0.54);
        approx_eq(c.output_usd, 0.015);
        approx_eq(c.total_usd, 0.555);
        approx_eq(c.cold_miss_usd, 0.513);
    }
}
