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
            },
            gemini: ProviderEndpointConfig {
                base_url: "https://generativelanguage.googleapis.com".to_string(),
                provider_type: Some("gemini".to_string()),
            },
            openai: ProviderEndpointConfig {
                base_url: "https://api.openai.com/v1".to_string(),
                provider_type: Some("openai".to_string()),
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
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            strategy: "cache_aware".to_string(),
            cache_aware: CacheAwareConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheAwareConfig {
    pub cold_tier_order: Vec<String>,
    pub keep_warm: bool,
}

impl Default for CacheAwareConfig {
    fn default() -> Self {
        Self {
            cold_tier_order: vec!["gemini/hydrogen".to_string(), "gemini/helium".to_string()],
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
}

impl Default for KeepaliveConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            providers: vec!["anthropic".to_string()],
            window: "90s".to_string(),
            max_pings: 3,
            min_session_tokens: 50_000,
        }
    }
}

impl KeepaliveConfig {
    pub fn window_duration(&self) -> Result<Duration> {
        parse_duration(&self.window)
    }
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CacheAwareFragment {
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
                if let Some(u) = &a.base_url {
                    self.providers.anthropic.base_url = u.clone();
                }
            }
            if let Some(g) = &p.gemini {
                if let Some(u) = &g.base_url {
                    self.providers.gemini.base_url = u.clone();
                }
            }
            if let Some(o) = &p.openai {
                if let Some(u) = &o.base_url {
                    self.providers.openai.base_url = u.clone();
                }
            }
            for (name, ep) in &p.custom {
                if let Some(url) = &ep.base_url {
                    self.providers.custom.insert(
                        name.clone(),
                        ProviderEndpointConfig {
                            base_url: url.clone(),
                            provider_type: ep.provider_type.clone(),
                        },
                    );
                }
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
                if let Some(order) = &ca.cold_tier_order {
                    self.routing.cache_aware.cold_tier_order = order.clone();
                }
                if let Some(kw) = ca.keep_warm {
                    self.routing.cache_aware.keep_warm = kw;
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

        for candidate in &self.routing.cache_aware.cold_tier_order {
            if !self.pricing.contains_key(candidate)
                && !self.cache_ttl.models.contains_key(candidate)
            {
                bail!(
                    "unknown model '{candidate}' in routing.cache_aware.cold_tier_order (declare it in [pricing] or [cache_ttl.models])"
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

pub struct EffectiveConfig {
    pub config: Arc<Config>,
    pub ttl: crate::ttl::TtlRegistry,
}

impl EffectiveConfig {
    fn new(config: Config) -> Self {
        let ttl = crate::ttl::TtlRegistry::from_config(&config.cache_ttl);
        Self {
            config: Arc::new(config),
            ttl,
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
