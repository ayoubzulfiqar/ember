use crate::util::ember_home;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub const BUILTIN_MANIFESTS: &[(&str, &str)] = &[
    ("anthropic", include_str!("manifests/anthropic.toml")),
    ("openai", include_str!("manifests/openai.toml")),
    ("google", include_str!("manifests/google.toml")),
    ("groq", include_str!("manifests/groq.toml")),
    ("together", include_str!("manifests/together.toml")),
    ("deepseek", include_str!("manifests/deepseek.toml")),
    ("mistral", include_str!("manifests/mistral.toml")),
    ("cohere", include_str!("manifests/cohere.toml")),
    ("openrouter", include_str!("manifests/openrouter.toml")),
    ("perplexity", include_str!("manifests/perplexity.toml")),
    ("fireworks", include_str!("manifests/fireworks.toml")),
    ("xai", include_str!("manifests/xai.toml")),
    ("azure-openai", include_str!("manifests/azure-openai.toml")),
    ("bedrock", include_str!("manifests/bedrock.toml")),
    ("vertex-ai", include_str!("manifests/vertex-ai.toml")),
    ("ollama", include_str!("manifests/ollama.toml")),
    ("lmstudio", include_str!("manifests/lmstudio.toml")),
    ("vllm", include_str!("manifests/vllm.toml")),
    ("llamacpp", include_str!("manifests/llamacpp.toml")),
    (
        "textgen-webui",
        include_str!("manifests/textgen-webui.toml"),
    ),
    (
        "litellm-proxy",
        include_str!("manifests/litellm-proxy.toml"),
    ),
    ("cerebras", include_str!("manifests/cerebras.toml")),
    ("sambanova", include_str!("manifests/sambanova.toml")),
    ("nvidia-nim", include_str!("manifests/nvidia-nim.toml")),
    ("novita", include_str!("manifests/novita.toml")),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderType {
    #[serde(rename = "openai-compatible")]
    OpenAiCompatible,
    #[serde(rename = "anthropic-compatible")]
    AnthropicCompatible,
    #[serde(rename = "gemini-compatible")]
    GeminiCompatible,
}

impl ProviderType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai-compatible",
            Self::AnthropicCompatible => "anthropic-compatible",
            Self::GeminiCompatible => "gemini-compatible",
        }
    }

    pub fn parse_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai-compatible" => Ok(Self::OpenAiCompatible),
            "anthropic" | "anthropic-compatible" => Ok(Self::AnthropicCompatible),
            "gemini" | "gemini-compatible" => Ok(Self::GeminiCompatible),
            other => bail!(
                "unknown provider type '{other}' (expected openai-compatible, anthropic-compatible, or gemini-compatible)"
            ),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderManifest {
    pub provider: ProviderSpec,
    #[serde(default)]
    pub detect: DetectSpec,
    #[serde(skip)]
    pub source_label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderSpec {
    pub name: String,
    pub r#type: ProviderType,
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: String,
    #[serde(default)]
    pub api_key_env_alt: Vec<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub models: Vec<ModelHint>,
    #[serde(default = "default_true")]
    pub requires_api_key: bool,
    #[serde(default)]
    pub requires_config: bool,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelHint {
    pub id: String,
    #[serde(default)]
    pub pricing: Option<ModelHintPricing>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelHintPricing {
    pub input: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_create: f64,
    pub output: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DetectSpec {
    #[serde(default)]
    pub env_vars: Vec<String>,
    #[serde(default)]
    pub probes: Vec<ProbeSpec>,
    #[serde(default)]
    pub configs: Vec<ConfigSourceSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeSpec {
    pub port: u16,
    pub path: String,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u32,
    #[serde(default = "default_expected_status")]
    pub expected_status: u16,
}

fn default_timeout_ms() -> u32 {
    1000
}

fn default_expected_status() -> u16 {
    200
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSourceSpec {
    pub tool: String,
    pub path: String,
    pub format: ConfigFormat,
    pub extractor: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigFormat {
    Yaml,
    Json,
    Toml,
}

pub fn user_providers_dir() -> PathBuf {
    ember_home().join("providers.d")
}

pub fn project_providers_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".ember").join("providers.d")
}

/// Load built-in manifests only (embedded in binary; <1ms).
pub fn load_builtin_manifests() -> Result<BTreeMap<String, ProviderManifest>> {
    let mut map = BTreeMap::new();
    for (name, raw) in BUILTIN_MANIFESTS {
        let mut m: ProviderManifest = toml::from_str(raw)
            .with_context(|| format!("invalid built-in provider manifest '{name}'"))?;
        m.source_label = format!("built-in (src/providers/manifests/{name}.toml)");
        validate_manifest(&m)?;
        map.insert(m.provider.name.clone(), m);
    }
    Ok(map)
}

/// Load manifests in precedence order:
/// 1. Built-in (embedded)
/// 2. User (`~/.ember/providers.d/*.toml`)
/// 3. Project (`<project>/.ember/providers.d/*.toml`, if provided)
///
/// Later entries override earlier ones with the same `provider.name`.
pub fn load_all_manifests(project_dir: Option<&Path>) -> Result<Vec<ProviderManifest>> {
    let user_dir = user_providers_dir();
    let project_dir = project_dir.map(project_providers_dir);
    load_manifests_from_dirs(Some(&user_dir), project_dir.as_deref())
}

pub fn load_manifests_from_dirs(
    user_dir: Option<&Path>,
    project_dir: Option<&Path>,
) -> Result<Vec<ProviderManifest>> {
    let mut map = load_builtin_manifests()?;
    for dir in [user_dir, project_dir].into_iter().flatten() {
        if !dir.is_dir() {
            continue;
        }
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
            .with_context(|| format!("failed to read provider manifests dir {}", dir.display()))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
            .collect();
        files.sort();
        for path in files {
            let m = load_manifest_file(&path)?;
            map.insert(m.provider.name.clone(), m);
        }
    }
    Ok(map.into_values().collect())
}

pub fn load_manifest_file(path: &Path) -> Result<ProviderManifest> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read provider manifest {}", path.display()))?;
    let mut m: ProviderManifest = toml::from_str(&raw)
        .with_context(|| format!("invalid TOML in provider manifest {}", path.display()))?;
    m.source_label = path.display().to_string();
    validate_manifest(&m)
        .with_context(|| format!("invalid provider manifest {}", path.display()))?;
    Ok(m)
}

pub fn validate_manifest(m: &ProviderManifest) -> Result<()> {
    if m.provider.name.trim().is_empty() {
        bail!("provider.name must not be empty");
    }
    let url = reqwest::Url::parse(&m.provider.base_url)
        .with_context(|| format!("invalid provider.base_url '{}'", m.provider.base_url))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        bail!(
            "provider.base_url '{}' must be HTTP(S) without embedded credentials",
            m.provider.base_url
        );
    }
    Ok(())
}

/// Mask an API key value for safe display/logging. Never expose full keys.
/// - length > 12: first 4 + "..." + last 4 (`sk-a...cdef`)
/// - length 8..=12: first 4 + "..." (`sk-a...`)
/// - length < 8: "..."
pub fn mask_api_key(val: &str) -> String {
    let chars: Vec<char> = val.chars().collect();
    let len = chars.len();
    if len > 12 {
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[len - 4..].iter().collect();
        format!("{head}...{tail}")
    } else if len >= 8 {
        let head: String = chars[..4].iter().collect();
        format!("{head}...")
    } else {
        "...".to_string()
    }
}

/// Generate a TOML manifest template for `ember providers register`.
pub fn render_manifest_template(
    name: &str,
    provider_type: ProviderType,
    base_url: &str,
    api_key_env: &str,
    localhost_port: Option<u16>,
) -> String {
    let requires_key = !api_key_env.trim().is_empty();
    let mut out = format!(
        "[provider]\nname = \"{name}\"\ntype = \"{}\"\nbase_url = \"{base_url}\"\napi_key_env = \"{api_key_env}\"\nrequires_api_key = {requires_key}\n",
        provider_type.as_str()
    );
    if requires_key {
        out.push_str(&format!("\n[detect]\nenv_vars = [\"{api_key_env}\"]\n"));
    }
    if let Some(port) = localhost_port {
        out.push_str(&format!(
            "\n[[detect.probes]]\nport = {port}\npath = \"/v1/models\"\ntimeout_ms = 1000\nexpected_status = 200\n"
        ));
    }
    out
}

/// Heuristic check: does a string look like a hardcoded API key literal instead of an env var name?
pub fn looks_like_inline_secret(val: &str) -> bool {
    let v = val.trim();
    if v.is_empty()
        || v.starts_with("os.environ/")
        || v.starts_with("env:")
        || v.starts_with("${")
        || v.starts_with('$')
    {
        return false;
    }
    // Common secret prefixes or long opaque tokens.
    let prefixes = ["sk-", "gsk_", "xai-", "AIza", "hf_", "pk-", "ak-", "r8_"];
    if prefixes.iter().any(|p| v.starts_with(p)) {
        return true;
    }
    v.len() >= 24
        && !v.contains('/')
        && !v.contains(' ')
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Check if an env var name is referenced by a manifest and warn if unset.
pub fn warn_missing_env_var(provider_name: &str, api_key_env: &str) {
    if !api_key_env.is_empty()
        && std::env::var(api_key_env)
            .ok()
            .filter(|v| !v.is_empty())
            .is_none()
    {
        tracing::warn!(
            provider = %provider_name,
            api_key_env = %api_key_env,
            "provider api_key_env is not set in environment"
        );
    }
}
