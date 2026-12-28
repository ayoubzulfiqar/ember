pub mod layers;
pub mod watch;

use crate::util::{default_config_path, expand_tilde, parse_duration, resolve_env_ref};
use anyhow::{bail, Context, Result};
use arc_swap::ArcSwap;
use globset::Glob;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub project: ProjectConfig,
    pub server: ServerConfig,
    pub providers: ProvidersConfig,
    pub cache_ttl: CacheTtlConfig,
    pub routing: RoutingConfig,
    pub compaction: CompactionConfig,
    pub keepalive: KeepaliveConfig,
    pub response_cache: ResponseCacheConfig,
    pub prefix_tracker: PrefixTrackerConfig,
    pub ttl_learning: TtlLearningConfig,
    pub prediction: PredictionConfig,
    pub prewarm: PrewarmConfig,
    pub agents: BTreeMap<String, AgentBehaviorConfig>,
    pub pricing: BTreeMap<String, PricingEntry>,
    pub storage: StorageConfig,
}

impl Default for Config {
    fn default() -> Self {
        let mut ttl_models = BTreeMap::new();
        ttl_models.insert("gemini/helium".to_string(), "120s".to_string());
        ttl_models.insert("gemini/hydrogen".to_string(), "300s".to_string());
        ttl_models.insert("gemini/neon".to_string(), "300s".to_string());
        ttl_models.insert("anthropic/claude-sonnet-*".to_string(), "300s".to_string());
        ttl_models.insert("anthropic/claude-opus-*".to_string(), "300s".to_string());
        ttl_models.insert("openai/gpt-4o".to_string(), "300s".to_string());

        let mut pricing = BTreeMap::new();
        pricing.insert(
            "gemini/helium".to_string(),
            PricingEntry {
                input: 1.50,
                cache_read: 0.075,
                cache_create: 1.875,
                output: 7.50,
                provider_type: Some("gemini".to_string()),
            },
        );
        pricing.insert(
            "gemini/hydrogen".to_string(),
            PricingEntry {
                input: 1.50,
                cache_read: 0.075,
                cache_create: 1.875,
                output: 7.50,
                provider_type: Some("gemini".to_string()),
            },
        );
        pricing.insert(
            "gemini/neon".to_string(),
            PricingEntry {
                input: 3.00,
                cache_read: 0.30,
                cache_create: 3.75,
                output: 15.00,
                provider_type: Some("gemini".to_string()),
            },
        );
        pricing.insert(
            "anthropic/claude-sonnet-4-5".to_string(),
            PricingEntry {
                input: 3.00,
                cache_read: 0.30,
                cache_create: 3.75,
                output: 15.00,
                provider_type: Some("anthropic".to_string()),
            },
        );
        pricing.insert(
            "openai/gpt-4o".to_string(),
            PricingEntry {
                input: 2.50,
                cache_read: 1.25,
                cache_create: 2.50,
                output: 10.00,
                provider_type: Some("openai".to_string()),
            },
        );

        Self {
            project: ProjectConfig::default(),
            server: ServerConfig::default(),
            providers: ProvidersConfig::default(),
            cache_ttl: CacheTtlConfig {
                enabled: true,
                default: "300s".to_string(),
                models: ttl_models,
            },
            routing: RoutingConfig::default(),
            compaction: CompactionConfig::default(),
            keepalive: KeepaliveConfig::default(),
            response_cache: ResponseCacheConfig::default(),
            prefix_tracker: PrefixTrackerConfig::default(),
            ttl_learning: TtlLearningConfig::default(),
            prediction: PredictionConfig::default(),
            prewarm: PrewarmConfig::default(),
            agents: BTreeMap::new(),
            pricing,
            storage: StorageConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub bind: String,
    pub admin_token: Option<String>,
    pub proxy_token: Option<String>,
    pub projects: BTreeMap<String, PathBuf>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:8080".to_string(),
            admin_token: None,
            proxy_token: None,
            projects: BTreeMap::new(),
        }
    }
}

impl ServerConfig {
    pub fn resolved_admin_token(&self) -> Option<String> {
        self.admin_token
            .as_deref()
            .and_then(resolve_env_ref)
            .or_else(|| {
                std::env::var("EMBER_ADMIN_TOKEN")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
    }

    pub fn resolved_proxy_token(&self) -> Option<String> {
        self.proxy_token
            .as_deref()
            .and_then(resolve_env_ref)
            .or_else(|| {
                std::env::var("EMBER_PROXY_TOKEN")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProvidersConfig {
    pub anthropic: ProviderEndpointConfig,
    pub gemini: ProviderEndpointConfig,
    pub openai: ProviderEndpointConfig,
    /// Arbitrary user-defined providers: `[providers."my-groq"] = { type = "openai-compatible", base_url = "..." }`
    #[serde(flatten)]
    pub custom: BTreeMap<String, ProviderEndpointConfig>,
}

impl Default for ProvidersConfig {
    fn default() -> Self {
        Self {
            anthropic: ProviderEndpointConfig {
                base_url: "https://api.anthropic.com".to_string(),
                provider_type: Some("anthropic".to_string()),
                caching: None,
                explicit_ttl: None,
                api_key_env: None,
                headers: BTreeMap::new(),
            },
            gemini: ProviderEndpointConfig {
                base_url: "https://generativelanguage.googleapis.com".to_string(),
                provider_type: Some("gemini".to_string()),
                caching: None,
                explicit_ttl: None,
                api_key_env: None,
                headers: BTreeMap::new(),
            },
            openai: ProviderEndpointConfig {
                base_url: "https://api.openai.com/v1".to_string(),
                provider_type: Some("openai".to_string()),
                caching: None,
                explicit_ttl: None,
                api_key_env: None,
                headers: BTreeMap::new(),
            },
            custom: BTreeMap::new(),
        }
    }
}

impl ProvidersConfig {
    /// Look up a provider by name (built-in or custom registry entry).
    pub fn get(&self, name: &str) -> Option<&ProviderEndpointConfig> {
        match name {
            "anthropic" => Some(&self.anthropic),
            "gemini" => Some(&self.gemini),
            "openai" => Some(&self.openai),
            other => self.custom.get(other),
        }
    }

    /// Iterate over all configured providers `(name, config)`.
    pub fn iter_all(&self) -> Vec<(String, &ProviderEndpointConfig)> {
        let mut out = vec![
            ("anthropic".to_string(), &self.anthropic),
            ("gemini".to_string(), &self.gemini),
            ("openai".to_string(), &self.openai),
        ];
        for (k, v) in &self.custom {
            out.push((k.clone(), v));
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderEndpointConfig {
    pub base_url: String,
    #[serde(default, rename = "type")]
    pub provider_type: Option<String>,
    /// Caching mode for Gemini providers: `"implicit"` (default) or `"explicit"` (`cachedContents`).
    #[serde(default)]
    pub caching: Option<String>,
    /// Explicit cache TTL (e.g. `"600s"`, up to `"3600s"` per Gemini docs).
    #[serde(default)]
    pub explicit_ttl: Option<String>,
    /// Name of the environment variable holding this provider's API key (never the value).
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Optional default headers to inject when absent on the incoming request.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

impl ProviderEndpointConfig {
    pub fn adapter_kind<'a>(&self, fallback: &'a str) -> &'a str {
        match self.provider_type.as_deref() {
            Some("anthropic") | Some("anthropic-compatible") => "anthropic",
            Some("gemini") | Some("gemini-compatible") => "gemini",
            Some("openai") | Some("openai-compatible") => "openai",
            _ => fallback,
        }
    }

    pub fn is_explicit_caching(&self) -> bool {
        self.caching
            .as_deref()
            .is_some_and(|mode| mode.eq_ignore_ascii_case("explicit"))
    }

    pub fn explicit_ttl_duration(&self) -> Result<Duration> {
        let raw = self.explicit_ttl.as_deref().unwrap_or("600s");
        parse_duration(raw)
    }

    /// Resolve the API key from the configured env var at request time.
    /// Never stores secrets in config; returns an error if `api_key_env` is non-empty and unset.
    pub fn resolve_api_key(&self) -> Result<Option<String>> {
        let Some(name) = self
            .api_key_env
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(None);
        };
        match std::env::var(name) {
            Ok(val) if !val.is_empty() => Ok(Some(val)),
            _ => bail!("provider api_key_env '{name}' is not set in environment"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheTtlConfig {
    pub enabled: bool,
    pub default: String,
    pub models: BTreeMap<String, String>,
}

impl Default for CacheTtlConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            default: "300s".to_string(),
            models: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RoutingConfig {
    pub strategy: String,
    pub cache_aware: CacheAwareConfig,
    pub subagent: SubagentRoutingConfig,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            strategy: "cache_aware".to_string(),
            cache_aware: CacheAwareConfig::default(),
            subagent: SubagentRoutingConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SubagentRoutingConfig {
    pub enabled: bool,
    pub model_override: Option<String>,
    pub inherit_parent_cache: bool,
}

impl Default for SubagentRoutingConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            model_override: None,
            inherit_parent_cache: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheAwareConfig {
    /// Models whose prompt cache can substitute when the target model's cache is cold.
    pub warm_alternatives: Vec<String>,
    pub keep_warm: bool,
}

impl Default for CacheAwareConfig {
    fn default() -> Self {
        Self {
            warm_alternatives: vec!["gemini/hydrogen".to_string(), "gemini/helium".to_string()],
            keep_warm: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CompactionConfig {
    pub enabled: bool,
    pub trigger_tokens: u64,
    pub target_tokens: u64,
    pub preserve_tokens: u64,
    pub summary_model: String,
    pub summary_api_key_env: Option<String>,
    pub preserve_patterns: Vec<String>,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            trigger_tokens: 80_000,
            target_tokens: 30_000,
            preserve_tokens: 8_000,
            summary_model: "gemini/hydrogen".to_string(),
            summary_api_key_env: None,
            preserve_patterns: vec![
                r"file: [\w/.-]+".to_string(),
                r"[A-Z][a-zA-Z0-9_]+::[a-zA-Z0-9_]+".to_string(),
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct KeepaliveConfig {
    pub enabled: bool,
    pub providers: Vec<String>,
    pub window: String,
    pub max_pings: u32,
    pub min_session_tokens: u64,
    /// Log a warning if a session's keepalive spend exceeds this amount in a 5h window.
    pub cost_warning_usd: f64,
}

impl Default for KeepaliveConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            providers: vec!["anthropic".to_string()],
            window: "90s".to_string(),
            max_pings: 3,
            min_session_tokens: 50_000,
            cost_warning_usd: 0.01,
        }
    }
}

impl KeepaliveConfig {
    pub fn window_duration(&self) -> Result<Duration> {
        parse_duration(&self.window)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ResponseCacheConfig {
    pub enabled: bool,
    pub ttl: String,
    pub max_size_mb: u64,
    pub max_entries: usize,
    pub cacheable_patterns: Vec<String>,
    pub never_cache_patterns: Vec<String>,
    pub redact_patterns: Vec<String>,
}

impl Default for ResponseCacheConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            ttl: "1h".to_string(),
            max_size_mb: 100,
            max_entries: 1000,
            cacheable_patterns: vec![
                r"^(read|show|list|what|summarize|explain|describe|find|search|locate|get)\b"
                    .to_string(),
            ],
            never_cache_patterns: vec![
                r"^(write|create|generate|apply|modify|edit|add|remove|delete|update|fix|refactor|rewrite)\b"
                    .to_string(),
            ],
            redact_patterns: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrefixTrackerConfig {
    pub enabled: bool,
}

impl Default for PrefixTrackerConfig {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TtlLearningConfig {
    pub enabled: bool,
    pub min_samples_per_bucket: usize,
    pub learning_interval_seconds: u64,
    pub auto_apply: bool,
    pub sample_retention_days: u64,
}

impl Default for TtlLearningConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_samples_per_bucket: 20,
            learning_interval_seconds: 300,
            auto_apply: false,
            sample_retention_days: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PredictionConfig {
    pub enabled: bool,
    pub min_confidence: f64,
}

impl Default for PredictionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_confidence: 0.3,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PrewarmConfig {
    pub enabled: bool,
    pub min_session_tokens: u64,
    pub max_per_session: u32,
    pub max_cost_usd: f64,
}

impl Default for PrewarmConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_session_tokens: 30_000,
            max_per_session: 3,
            max_cost_usd: 0.05,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentBehaviorConfig {
    pub response_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PricingEntry {
    pub input: f64,
    pub cache_read: f64,
    pub cache_create: f64,
    pub output: f64,
    #[serde(default)]
    pub provider_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    pub path: String,
    pub durable: bool,
    pub session_ttl: String,
    pub cache_max_entries: usize,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            path: "~/.ember/daemon.db".to_string(),
            durable: false,
            session_ttl: "1h".to_string(),
            cache_max_entries: 4096,
        }
    }
}

impl StorageConfig {
    pub fn resolved_path(&self) -> PathBuf {
        if let Ok(env_path) = std::env::var("EMBER_STORAGE_PATH") {
            if !env_path.is_empty() {
                return expand_tilde(&env_path);
            }
        }
        expand_tilde(&self.path)
    }

    pub fn session_ttl_duration(&self) -> Result<Duration> {
        parse_duration(&self.session_ttl)
    }
}

/// Partial configuration fragment used for 6-layer merging.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConfigFragment {
    pub project: Option<ProjectFragment>,
    pub server: Option<ServerFragment>,
    pub providers: Option<ProvidersFragment>,
    pub cache_ttl: Option<CacheTtlFragment>,
    pub routing: Option<RoutingFragment>,
    pub compaction: Option<CompactionFragment>,
    pub keepalive: Option<KeepaliveFragment>,
    pub response_cache: Option<ResponseCacheFragment>,
    pub prefix_tracker: Option<PrefixTrackerFragment>,
    pub ttl_learning: Option<TtlLearningFragment>,
    pub prediction: Option<PredictionFragment>,
    pub prewarm: Option<PrewarmFragment>,
    pub agents: Option<BTreeMap<String, AgentBehaviorFragment>>,
    pub pricing: Option<BTreeMap<String, PricingFragment>>,
    pub storage: Option<StorageFragment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectFragment {
    pub name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerFragment {
    pub bind: Option<String>,
    pub admin_token: Option<String>,
    pub proxy_token: Option<String>,
    pub projects: Option<BTreeMap<String, PathBuf>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProvidersFragment {
    pub anthropic: Option<ProviderEndpointFragment>,
    pub gemini: Option<ProviderEndpointFragment>,
    pub openai: Option<ProviderEndpointFragment>,
    #[serde(flatten)]
    pub custom: BTreeMap<String, ProviderEndpointFragment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderEndpointFragment {
    pub base_url: Option<String>,
    #[serde(rename = "type")]
    pub provider_type: Option<String>,
    pub caching: Option<String>,
    pub explicit_ttl: Option<String>,
    pub api_key_env: Option<String>,
    pub headers: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheTtlFragment {
    pub enabled: Option<bool>,
    pub default: Option<String>,
    pub models: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutingFragment {
    pub strategy: Option<String>,
    pub cache_aware: Option<CacheAwareFragment>,
    pub subagent: Option<SubagentRoutingFragment>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubagentRoutingFragment {
    pub enabled: Option<bool>,
    pub model_override: Option<String>,
    pub inherit_parent_cache: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheAwareFragment {
    pub warm_alternatives: Option<Vec<String>>,
    /// Deprecated alias for `warm_alternatives`.
    pub cold_tier_order: Option<Vec<String>>,
    pub keep_warm: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompactionFragment {
    pub enabled: Option<bool>,
    pub trigger_tokens: Option<u64>,
    pub target_tokens: Option<u64>,
    pub preserve_tokens: Option<u64>,
    pub summary_model: Option<String>,
    pub summary_api_key_env: Option<String>,
    pub preserve_patterns: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeepaliveFragment {
    pub enabled: Option<bool>,
    pub providers: Option<Vec<String>>,
    pub window: Option<String>,
    pub max_pings: Option<u32>,
    pub min_session_tokens: Option<u64>,
    pub cost_warning_usd: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResponseCacheFragment {
    pub enabled: Option<bool>,
    pub ttl: Option<String>,
    pub max_size_mb: Option<u64>,
    pub max_entries: Option<usize>,
    pub cacheable_patterns: Option<Vec<String>>,
    pub never_cache_patterns: Option<Vec<String>>,
    pub redact_patterns: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrefixTrackerFragment {
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TtlLearningFragment {
    pub enabled: Option<bool>,
    pub min_samples_per_bucket: Option<usize>,
    pub learning_interval_seconds: Option<u64>,
    pub auto_apply: Option<bool>,
    pub sample_retention_days: Option<u64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PredictionFragment {
    pub enabled: Option<bool>,
    pub min_confidence: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrewarmFragment {
    pub enabled: Option<bool>,
    pub min_session_tokens: Option<u64>,
    pub max_per_session: Option<u32>,
    pub max_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentBehaviorFragment {
    pub response_cache: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PricingFragment {
    pub input: Option<f64>,
    pub cache_read: Option<f64>,
    pub cache_create: Option<f64>,
    pub output: Option<f64>,
    pub provider_type: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StorageFragment {
    pub path: Option<String>,
    pub durable: Option<bool>,
    pub session_ttl: Option<String>,
    pub cache_max_entries: Option<usize>,
}

impl Config {
    /// Load global config from `path` (or `~/.ember/default-config.toml`), merged over compiled defaults.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut cfg = Config::default();
        let target = path
            .map(Path::to_path_buf)
            .unwrap_or_else(default_config_path);
        if target.exists() {
            let frag = load_fragment(&target)?;
            cfg.apply_fragment(&frag);
        }
        cfg.validate()
            .with_context(|| format!("invalid configuration in {}", target.display()))?;
        Ok(cfg)
    }

    /// Parse and validate from a TOML string (used in tests and config validate).
    pub fn from_toml_str(input: &str) -> Result<Self> {
        let frag: ConfigFragment = toml::from_str(input).context("TOML parse error")?;
        let mut cfg = Config::default();
        cfg.apply_fragment(&frag);
        cfg.validate()?;
        Ok(cfg)
    }

    /// Apply a partial fragment on top of this config (override wins).
    pub fn apply_fragment(&mut self, frag: &ConfigFragment) {
        if let Some(p) = &frag.project {
            if p.name.is_some() {
                self.project.name = p.name.clone();
            }
        }
        if let Some(s) = &frag.server {
            if let Some(bind) = &s.bind {
                self.server.bind = bind.clone();
            }
            if s.admin_token.is_some() {
                self.server.admin_token = s.admin_token.clone();
            }
            if s.proxy_token.is_some() {
                self.server.proxy_token = s.proxy_token.clone();
            }
            if let Some(projects) = &s.projects {
                self.server.projects.extend(projects.clone());
            }
        }
        if let Some(p) = &frag.providers {
            if let Some(a) = &p.anthropic {
                apply_provider_fragment(&mut self.providers.anthropic, a);
            }
            if let Some(g) = &p.gemini {
                apply_provider_fragment(&mut self.providers.gemini, g);
            }
            if let Some(o) = &p.openai {
                apply_provider_fragment(&mut self.providers.openai, o);
            }
            for (name, ep) in &p.custom {
                let entry = self
                    .providers
                    .custom
                    .entry(name.clone())
                    .or_insert_with(|| ProviderEndpointConfig {
                        base_url: String::new(),
                        provider_type: ep.provider_type.clone(),
                        caching: None,
                        explicit_ttl: None,
                        api_key_env: None,
                        headers: BTreeMap::new(),
                    });
                apply_provider_fragment(entry, ep);
            }
        }
        if let Some(ttl) = &frag.cache_ttl {
            if let Some(en) = ttl.enabled {
                self.cache_ttl.enabled = en;
            }
            if let Some(def) = &ttl.default {
                self.cache_ttl.default = def.clone();
            }
            if let Some(models) = &ttl.models {
                for (k, v) in models {
                    self.cache_ttl.models.insert(k.clone(), v.clone());
                }
            }
        }
        if let Some(r) = &frag.routing {
            if let Some(strat) = &r.strategy {
                self.routing.strategy = strat.clone();
            }
            if let Some(ca) = &r.cache_aware {
                if ca.cold_tier_order.is_some() {
                    tracing::warn!(
                        "deprecated: cold_tier_order is now warm_alternatives; run ember config migrate"
                    );
                }
                if let Some(alts) = &ca.warm_alternatives {
                    self.routing.cache_aware.warm_alternatives = alts.clone();
                } else if let Some(order) = &ca.cold_tier_order {
                    self.routing.cache_aware.warm_alternatives = order.clone();
                }
                if let Some(kw) = ca.keep_warm {
                    self.routing.cache_aware.keep_warm = kw;
                }
            }
            if let Some(sa) = &r.subagent {
                if let Some(en) = sa.enabled {
                    self.routing.subagent.enabled = en;
                }
                if sa.model_override.is_some() {
                    self.routing.subagent.model_override = sa.model_override.clone();
                }
                if let Some(inh) = sa.inherit_parent_cache {
                    self.routing.subagent.inherit_parent_cache = inh;
                }
            }
        }
        if let Some(c) = &frag.compaction {
            if let Some(en) = c.enabled {
                self.compaction.enabled = en;
            }
            if let Some(t) = c.trigger_tokens {
                self.compaction.trigger_tokens = t;
            }
            if let Some(t) = c.target_tokens {
                self.compaction.target_tokens = t;
            }
            if let Some(t) = c.preserve_tokens {
                self.compaction.preserve_tokens = t;
            }
            if let Some(m) = &c.summary_model {
                self.compaction.summary_model = m.clone();
            }
            if c.summary_api_key_env.is_some() {
                self.compaction.summary_api_key_env = c.summary_api_key_env.clone();
            }
            if let Some(pats) = &c.preserve_patterns {
                self.compaction.preserve_patterns = pats.clone();
            }
        }
        if let Some(k) = &frag.keepalive {
            if let Some(en) = k.enabled {
                self.keepalive.enabled = en;
            }
            if let Some(provs) = &k.providers {
                self.keepalive.providers = provs.clone();
            }
            if let Some(w) = &k.window {
                self.keepalive.window = w.clone();
            }
            if let Some(mp) = k.max_pings {
                self.keepalive.max_pings = mp;
            }
            if let Some(min) = k.min_session_tokens {
                self.keepalive.min_session_tokens = min;
            }
            if let Some(warn_usd) = k.cost_warning_usd {
                self.keepalive.cost_warning_usd = warn_usd;
            }
        }
        if let Some(rc) = &frag.response_cache {
            if let Some(en) = rc.enabled {
                self.response_cache.enabled = en;
            }
            if let Some(ttl) = &rc.ttl {
                self.response_cache.ttl = ttl.clone();
            }
            if let Some(mb) = rc.max_size_mb {
                self.response_cache.max_size_mb = mb;
            }
            if let Some(max) = rc.max_entries {
                self.response_cache.max_entries = max;
            }
            if let Some(p) = &rc.cacheable_patterns {
                self.response_cache.cacheable_patterns = p.clone();
            }
            if let Some(p) = &rc.never_cache_patterns {
                self.response_cache.never_cache_patterns = p.clone();
            }
            if let Some(p) = &rc.redact_patterns {
                self.response_cache.redact_patterns = p.clone();
            }
        }
        if let Some(pt) = &frag.prefix_tracker {
            if let Some(en) = pt.enabled {
                self.prefix_tracker.enabled = en;
            }
        }
        if let Some(tl) = &frag.ttl_learning {
            if let Some(en) = tl.enabled {
                self.ttl_learning.enabled = en;
            }
            if let Some(m) = tl.min_samples_per_bucket {
                self.ttl_learning.min_samples_per_bucket = m;
            }
            if let Some(i) = tl.learning_interval_seconds {
                self.ttl_learning.learning_interval_seconds = i;
            }
            if let Some(a) = tl.auto_apply {
                self.ttl_learning.auto_apply = a;
            }
            if let Some(r) = tl.sample_retention_days {
                self.ttl_learning.sample_retention_days = r;
            }
        }
        if let Some(pr) = &frag.prediction {
            if let Some(en) = pr.enabled {
                self.prediction.enabled = en;
            }
            if let Some(mc) = pr.min_confidence {
                self.prediction.min_confidence = mc;
            }
        }
        if let Some(pw) = &frag.prewarm {
            if let Some(en) = pw.enabled {
                self.prewarm.enabled = en;
            }
            if let Some(t) = pw.min_session_tokens {
                self.prewarm.min_session_tokens = t;
            }
            if let Some(m) = pw.max_per_session {
                self.prewarm.max_per_session = m;
            }
            if let Some(c) = pw.max_cost_usd {
                self.prewarm.max_cost_usd = c;
            }
        }
        if let Some(agents) = &frag.agents {
            for (name, af) in agents {
                let entry = self.agents.entry(name.clone()).or_default();
                if let Some(rc) = af.response_cache {
                    entry.response_cache = rc;
                }
            }
        }
        if let Some(pricing) = &frag.pricing {
            for (model, entry) in pricing {
                let existing = self.pricing.get(model).cloned().unwrap_or(PricingEntry {
                    input: 0.0,
                    cache_read: 0.0,
                    cache_create: 0.0,
                    output: 0.0,
                    provider_type: None,
                });
                self.pricing.insert(
                    model.clone(),
                    PricingEntry {
                        input: entry.input.unwrap_or(existing.input),
                        cache_read: entry.cache_read.unwrap_or(existing.cache_read),
                        cache_create: entry.cache_create.unwrap_or(existing.cache_create),
                        output: entry.output.unwrap_or(existing.output),
                        provider_type: entry.provider_type.clone().or(existing.provider_type),
                    },
                );
            }
        }
        if let Some(st) = &frag.storage {
            if let Some(p) = &st.path {
                self.storage.path = p.clone();
            }
            if let Some(d) = st.durable {
                self.storage.durable = d;
            }
            if let Some(t) = &st.session_ttl {
                self.storage.session_ttl = t.clone();
            }
            if let Some(m) = st.cache_max_entries {
                self.storage.cache_max_entries = m;
            }
        }
    }

    /// Validate all fields, failing fast with clear messages.
    pub fn validate(&self) -> Result<()> {
        for (name, endpoint) in self.providers.iter_all() {
            let url = reqwest::Url::parse(&endpoint.base_url)
                .with_context(|| format!("invalid providers.{name}.base_url"))?;
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
                || url.host_str().is_none()
            {
                bail!("providers.{name}.base_url must be an HTTP(S) URL without embedded credentials, query, or fragment");
            }
            if let Some(mode) = &endpoint.caching {
                if !matches!(mode.to_ascii_lowercase().as_str(), "implicit" | "explicit") {
                    bail!(
                        "providers.{name}.caching must be 'implicit' or 'explicit' (got '{mode}')"
                    );
                }
            }
            if let Some(ttl_raw) = &endpoint.explicit_ttl {
                let dur = parse_duration(ttl_raw)
                    .with_context(|| format!("invalid providers.{name}.explicit_ttl"))?;
                if dur.as_secs() == 0 || dur.as_secs() > 3600 {
                    bail!(
                        "providers.{name}.explicit_ttl must be between 1s and 3600s (got '{ttl_raw}')"
                    );
                }
            }
            if let Some(env_name) = &endpoint.api_key_env {
                if !env_name.trim().is_empty() {
                    crate::providers::manifest::warn_missing_env_var(&name, env_name);
                }
            }
        }
        for pattern in &self.compaction.preserve_patterns {
            regex::Regex::new(pattern)
                .with_context(|| format!("invalid compaction preserve pattern {pattern:?}"))?;
        }
        if !matches!(
            self.routing.strategy.as_str(),
            "cache_aware" | "pass_through"
        ) {
            bail!("routing.strategy must be cache_aware or pass_through");
        }
        for (name, path) in &self.server.projects {
            if name.trim().is_empty() || !path.is_absolute() {
                bail!("server.projects requires nonempty names and absolute directory paths");
            }
        }
        parse_duration(&self.cache_ttl.default).context("cache_ttl.default")?;
        for (pattern, dur) in &self.cache_ttl.models {
            Glob::new(pattern)
                .with_context(|| format!("invalid glob pattern '{pattern}' in cache_ttl.models"))?;
            parse_duration(dur)
                .with_context(|| format!("invalid duration for cache_ttl.models.\"{pattern}\""))?;
        }
        parse_duration(&self.keepalive.window).context("keepalive.window")?;
        if !self.keepalive.cost_warning_usd.is_finite() || self.keepalive.cost_warning_usd < 0.0 {
            bail!(
                "keepalive.cost_warning_usd must be finite and >= 0 (got {})",
                self.keepalive.cost_warning_usd
            );
        }
        parse_duration(&self.response_cache.ttl).context("response_cache.ttl")?;
        for pattern in self
            .response_cache
            .cacheable_patterns
            .iter()
            .chain(&self.response_cache.never_cache_patterns)
            .chain(&self.response_cache.redact_patterns)
        {
            regex::Regex::new(pattern)
                .with_context(|| format!("invalid response_cache regex pattern {pattern:?}"))?;
        }
        parse_duration(&self.storage.session_ttl).context("storage.session_ttl")?;

        if self.compaction.trigger_tokens <= self.compaction.target_tokens {
            bail!(
                "compaction.trigger_tokens ({}) must be greater than compaction.target_tokens ({})",
                self.compaction.trigger_tokens,
                self.compaction.target_tokens
            );
        }

        for (model, entry) in &self.pricing {
            for (field, val) in [
                ("input", entry.input),
                ("cache_read", entry.cache_read),
                ("cache_create", entry.cache_create),
                ("output", entry.output),
            ] {
                if !val.is_finite() || val < 0.0 {
                    bail!(
                        "malformed pricing for '{model}': field '{field}' must be finite and >= 0 (got {val})"
                    );
                }
            }
        }

        for candidate in &self.routing.cache_aware.warm_alternatives {
            if !self.pricing.contains_key(candidate)
                && !self.cache_ttl.models.contains_key(candidate)
            {
                bail!(
                    "unknown model '{candidate}' in routing.cache_aware.warm_alternatives (declare it in [pricing] or [cache_ttl.models])"
                );
            }
        }

        Ok(())
    }

    /// Return a copy with secret fields redacted (for `/_ember/config` and `ember config show`).
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        if copy.server.admin_token.is_some() {
            copy.server.admin_token = Some("[REDACTED]".to_string());
        }
        if copy.server.proxy_token.is_some() {
            copy.server.proxy_token = Some("[REDACTED]".to_string());
        }
        copy
    }
}

pub fn load_fragment(path: &Path) -> Result<ConfigFragment> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read config file {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("failed to parse TOML in {}", path.display()))
}

fn apply_provider_fragment(target: &mut ProviderEndpointConfig, frag: &ProviderEndpointFragment) {
    if let Some(u) = &frag.base_url {
        target.base_url = u.clone();
    }
    if frag.provider_type.is_some() {
        target.provider_type = frag.provider_type.clone();
    }
    if frag.caching.is_some() {
        target.caching = frag.caching.clone();
    }
    if frag.explicit_ttl.is_some() {
        target.explicit_ttl = frag.explicit_ttl.clone();
    }
    if frag.api_key_env.is_some() {
        target.api_key_env = frag.api_key_env.clone();
    }
    if let Some(headers) = &frag.headers {
        target.headers.extend(headers.clone());
    }
}

/// Detect deprecated config keys present in raw TOML text (grace-period warnings).
pub fn deprecated_warnings_in_toml(raw: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let frag: std::result::Result<ConfigFragment, _> = toml::from_str(raw);
    if let Ok(frag) = frag {
        if frag
            .routing
            .as_ref()
            .and_then(|r| r.cache_aware.as_ref())
            .and_then(|ca| ca.cold_tier_order.as_ref())
            .is_some()
        {
            warnings.push(
                "deprecated: cold_tier_order is now warm_alternatives; run ember config migrate"
                    .to_string(),
            );
        }
    }
    warnings
}

/// Rewrite deprecated `cold_tier_order` keys to `warm_alternatives` in place,
/// preserving comments and formatting. Returns `(updated_toml, replacements)`.
pub fn migrate_deprecated_toml(raw: &str) -> (String, usize) {
    let mut out = String::with_capacity(raw.len() + 32);
    let mut count = 0usize;
    let mut in_cache_aware = false;
    for segment in raw.split_inclusive('\n') {
        let trimmed = segment.trim();
        if trimmed.starts_with('[') && !trimmed.starts_with('#') {
            in_cache_aware = trimmed == "[routing.cache_aware]";
            out.push_str(segment);
            continue;
        }
        if in_cache_aware {
            let leading_ws_len = segment.len() - segment.trim_start().len();
            let rest = &segment[leading_ws_len..];
            if let Some(after) = rest.strip_prefix("cold_tier_order") {
                if after.starts_with([' ', '\t', '=']) {
                    out.push_str(&segment[..leading_ws_len]);
                    out.push_str("warm_alternatives");
                    out.push_str(after);
                    count += 1;
                    continue;
                }
            }
        }
        out.push_str(segment);
    }
    (out, count)
}

pub struct EffectiveConfig {
    pub config: Arc<Config>,
    pub ttl: crate::ttl::TtlRegistry,
    pub response_cache_matcher: crate::response_cache::ResponseCacheMatcher,
}

impl EffectiveConfig {
    fn new(config: Config) -> Self {
        let ttl = crate::ttl::TtlRegistry::from_config(&config.cache_ttl);
        let response_cache_matcher =
            crate::response_cache::ResponseCacheMatcher::from_config(&config.response_cache);
        Self {
            config: Arc::new(config),
            ttl,
            response_cache_matcher,
        }
    }
}

/// Lock-free config store backed by `ArcSwap`.
pub struct ConfigStore {
    inner: ArcSwap<EffectiveConfig>,
    path: PathBuf,
    layer_cache: Arc<layers::LayerCache>,
}

impl ConfigStore {
    pub fn new(config: Config, path: PathBuf) -> Self {
        Self {
            inner: ArcSwap::from_pointee(EffectiveConfig::new(config)),
            path,
            layer_cache: Arc::new(layers::LayerCache::new()),
        }
    }

    pub fn load_global(path: Option<&Path>) -> Result<Self> {
        let p = path
            .map(Path::to_path_buf)
            .unwrap_or_else(default_config_path);
        let cfg = Config::load(Some(&p))?;
        Ok(Self::new(cfg, p))
    }

    /// Lock-free load (~20ns).
    pub fn load(&self) -> Arc<Config> {
        Arc::clone(&self.inner.load().config)
    }

    pub fn load_effective(&self) -> Arc<EffectiveConfig> {
        self.inner.load_full()
    }

    pub async fn resolve_request(
        &self,
        project: &Path,
        agent: &str,
        model: &str,
    ) -> Arc<EffectiveConfig> {
        self.resolve_request_from(self.load_effective(), project, agent, model)
            .await
    }

    pub(crate) async fn resolve_request_from(
        &self,
        base: Arc<EffectiveConfig>,
        project: &Path,
        agent: &str,
        model: &str,
    ) -> Arc<EffectiveConfig> {
        self.layer_cache
            .resolve_request(base, project, agent, model)
            .await
    }

    /// Path to the global config file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Access the layered config cache.
    pub fn layers(&self) -> &Arc<layers::LayerCache> {
        &self.layer_cache
    }

    /// Resolve effective 6-layer config for `(project_dir, agent, model)`.
    pub fn resolve(&self, project_dir: &Path, agent: &str, model: &str) -> Arc<Config> {
        let base = self.load();
        self.layer_cache
            .resolve_now(&base, project_dir, agent, model)
    }

    /// Re-read and validate global config, swapping atomically only if valid.
    pub fn reload(&self) -> Result<()> {
        let next = Config::load(Some(&self.path))?;
        self.inner.store(Arc::new(EffectiveConfig::new(next)));
        self.layer_cache.invalidate_all();
        tracing::info!(path = %self.path.display(), "config reloaded");
        Ok(())
    }

    /// Invalidate layered cache (e.g. when a project config file changes).
    pub fn invalidate_layers(&self) {
        self.layer_cache.invalidate_all();
    }
}
