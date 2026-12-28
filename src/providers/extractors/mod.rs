use crate::providers::manifest::{looks_like_inline_secret, ProviderManifest, ProviderType};
use crate::util::expand_tilde;
use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposedProvider {
    pub name: String,
    pub r#type: ProviderType,
    pub base_url: String,
    pub api_key_env: String,
    pub source: &'static str, // "env_var" | "probe" | "litellm_config" | "continue_config" | ...
    pub confidence: f32,
    #[serde(default)]
    pub notes: Vec<String>,
    #[serde(default)]
    pub masked_key: Option<String>,
    #[serde(default)]
    pub requires_config: bool,
}

#[derive(Debug, Clone)]
pub struct ConfigSourceHit {
    pub tool: &'static str,
    pub path: PathBuf,
    pub providers: Vec<ProposedProvider>,
}

type ExtractorFn = fn(&Path, &[ProviderManifest]) -> Result<Vec<ProposedProvider>>;

/// Scrape all supported external tool configs (strictly read-only).
pub fn scrape_all_tools(manifests: &[ProviderManifest]) -> Vec<ConfigSourceHit> {
    let sources: [(&'static str, &str, ExtractorFn); 6] = [
        ("litellm", "~/.config/litellm/config.yaml", extract_litellm),
        ("continue", "~/.continue/config.json", extract_continue),
        ("aider", "~/.aider.conf.yml", extract_aider),
        ("codex", "~/.codex/config.toml", extract_codex),
        ("claude-code", "~/.claude/settings.json", extract_claude_env),
        ("opencode", "~/.opencode/config.json", extract_opencode),
    ];

    let mut out = Vec::new();
    for (tool, raw_path, extractor) in sources {
        let path = expand_tilde(raw_path);
        if !path.is_file() {
            continue;
        }
        match extractor(&path, manifests) {
            Ok(providers) if !providers.is_empty() => out.push(ConfigSourceHit {
                tool,
                path,
                providers,
            }),
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(tool, path = %path.display(), %error, "skipping unreadable tool config");
            }
        }
    }
    out
}

fn find_manifest<'a>(
    manifests: &'a [ProviderManifest],
    name: &str,
) -> Option<&'a ProviderManifest> {
    manifests.iter().find(|m| {
        m.provider.name.eq_ignore_ascii_case(name)
            || (name.eq_ignore_ascii_case("gemini") && m.provider.name == "google")
    })
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn extract_env_ref(raw: &str) -> Option<String> {
    let s = unquote(raw);
    if looks_like_inline_secret(&s) {
        return None;
    }
    if let Some(rest) = s.strip_prefix("os.environ/") {
        return Some(rest.trim().to_string()).filter(|v| !v.is_empty());
    }
    if let Some(rest) = s.strip_prefix("env:") {
        return Some(rest.trim().to_string()).filter(|v| !v.is_empty());
    }
    if let Some(rest) = s
        .strip_prefix("${{ secrets.")
        .and_then(|x| x.strip_suffix("}}"))
    {
        return Some(rest.trim().to_string()).filter(|v| !v.is_empty());
    }
    if let Some(rest) = s.strip_prefix("${").and_then(|x| x.strip_suffix('}')) {
        return Some(rest.trim().to_string()).filter(|v| !v.is_empty());
    }
    None
}

/// Extract providers from LiteLLM YAML (`model_list:`).
pub fn extract_litellm(
    path: &Path,
    manifests: &[ProviderManifest],
) -> Result<Vec<ProposedProvider>> {
    let raw = std::fs::read_to_string(path)?;
    if !raw.contains("model_list:") && !raw.trim().is_empty() {
        bail!("unexpected LiteLLM YAML layout (missing model_list)");
    }

    let mut out: Vec<ProposedProvider> = Vec::new();
    let mut cur_model: Option<String> = None;
    let mut cur_api_key: Option<String> = None;
    let mut cur_api_base: Option<String> = None;
    let mut saw_list_entry = false;

    let flush = |model: &mut Option<String>,
                 api_key: &mut Option<String>,
                 api_base: &mut Option<String>,
                 out: &mut Vec<ProposedProvider>| {
        let Some(m) = model.take() else {
            *api_key = None;
            *api_base = None;
            return;
        };
        let key_raw = api_key.take();
        let base_raw = api_base.take();
        let prov_name = m
            .split_once('/')
            .map(|(p, _)| p.trim().to_ascii_lowercase())
            .unwrap_or_else(|| {
                if m.starts_with("claude") {
                    "anthropic".to_string()
                } else if m.starts_with("gemini") {
                    "google".to_string()
                } else {
                    "openai".to_string()
                }
            });
        let manifest = find_manifest(manifests, &prov_name);
        let api_key_env = match key_raw.as_deref() {
            Some(raw_k) if looks_like_inline_secret(raw_k) => {
                tracing::warn!(provider = %prov_name, "inline API key found in LiteLLM config; refusing to extract");
                String::new()
            }
            Some(raw_k) => extract_env_ref(raw_k).unwrap_or_default(),
            None => manifest
                .map(|mf| mf.provider.api_key_env.clone())
                .unwrap_or_default(),
        };
        let (base_url, has_explicit_base) = match base_raw.filter(|b| !b.is_empty()) {
            Some(b) => (b, true),
            None => (
                manifest
                    .map(|mf| mf.provider.base_url.clone())
                    .unwrap_or_else(|| "https://api.openai.com/v1".into()),
                false,
            ),
        };
        let ptype = manifest
            .map(|mf| mf.provider.r#type)
            .unwrap_or(ProviderType::OpenAiCompatible);
        let confidence = if has_explicit_base && !api_key_env.is_empty() {
            0.9
        } else if manifest.is_some() {
            0.7
        } else {
            0.5
        };
        if !out.iter().any(|p| p.name == prov_name) {
            out.push(ProposedProvider {
                name: prov_name,
                r#type: ptype,
                base_url,
                api_key_env,
                source: "litellm_config",
                confidence,
                notes: vec![format!("from LiteLLM model {m}")],
                masked_key: None,
                requires_config: false,
            });
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with("- model_name:") || trimmed.starts_with("-model_name:") {
            if saw_list_entry {
                flush(
                    &mut cur_model,
                    &mut cur_api_key,
                    &mut cur_api_base,
                    &mut out,
                );
            }
            saw_list_entry = true;
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = unquote(v);
            match key {
                "model" if saw_list_entry => cur_model = Some(val),
                "api_key" if saw_list_entry => cur_api_key = Some(val),
                "api_base" if saw_list_entry => cur_api_base = Some(val),
                _ => {}
            }
        }
    }
    if saw_list_entry {
        flush(
            &mut cur_model,
            &mut cur_api_key,
            &mut cur_api_base,
            &mut out,
        );
    }
    Ok(out)
}

/// Extract providers from Continue JSON (`~/.continue/config.json`).
pub fn extract_continue(
    path: &Path,
    manifests: &[ProviderManifest],
) -> Result<Vec<ProposedProvider>> {
    let raw = std::fs::read_to_string(path)?;
    let root: JsonValue = serde_json::from_str(&raw)?;
    let mut out = Vec::new();
    let Some(models) = root.get("models").and_then(JsonValue::as_array) else {
        return Ok(out);
    };
    for m in models {
        let Some(prov_raw) = m.get("provider").and_then(JsonValue::as_str) else {
            continue;
        };
        let prov_name = prov_raw.trim().to_ascii_lowercase();
        if out.iter().any(|p: &ProposedProvider| p.name == prov_name) {
            continue;
        }
        let manifest = find_manifest(manifests, &prov_name);
        let api_key_env = match m.get("apiKey").and_then(JsonValue::as_str) {
            Some(raw_k) if looks_like_inline_secret(raw_k) => {
                tracing::warn!(tool = "continue", provider = %prov_name, "inline API key found in Continue config; skipping extraction");
                continue;
            }
            Some(raw_k) => extract_env_ref(raw_k).unwrap_or_else(|| {
                manifest
                    .map(|mf| mf.provider.api_key_env.clone())
                    .unwrap_or_default()
            }),
            None => manifest
                .map(|mf| mf.provider.api_key_env.clone())
                .unwrap_or_default(),
        };
        let explicit_base = m
            .get("apiBase")
            .and_then(JsonValue::as_str)
            .map(str::to_string);
        let base_url = explicit_base.clone().unwrap_or_else(|| {
            manifest
                .map(|mf| mf.provider.base_url.clone())
                .unwrap_or_else(|| "https://api.openai.com/v1".into())
        });
        let ptype = manifest
            .map(|mf| mf.provider.r#type)
            .unwrap_or(ProviderType::OpenAiCompatible);
        let confidence = if explicit_base.is_some() && !api_key_env.is_empty() {
            0.9
        } else if manifest.is_some() {
            0.7
        } else {
            0.5
        };
        out.push(ProposedProvider {
            name: prov_name,
            r#type: ptype,
            base_url,
            api_key_env,
            source: "continue_config",
            confidence,
            notes: vec!["extracted from Continue config".into()],
            masked_key: None,
            requires_config: false,
        });
    }
    Ok(out)
}

/// Extract provider from Aider YAML (`~/.aider.conf.yml`).
pub fn extract_aider(path: &Path, manifests: &[ProviderManifest]) -> Result<Vec<ProposedProvider>> {
    let raw = std::fs::read_to_string(path)?;
    let mut model: Option<String> = None;
    let mut openai_key: Option<String> = None;
    let mut anthropic_key: Option<String> = None;
    let mut openai_base: Option<String> = None;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            bail!("malformed YAML line in Aider config: '{trimmed}'");
        };
        let key = k.trim();
        let val = unquote(v);
        match key {
            "model" => model = Some(val),
            "openai-api-key" => openai_key = Some(val),
            "anthropic-api-key" => anthropic_key = Some(val),
            "openai-api-base" => openai_base = Some(val),
            _ => {}
        }
    }

    let mut out = Vec::new();
    let inferred = model.as_deref().map(|m| {
        if m.contains("claude") {
            "anthropic"
        } else if m.contains("gemini") {
            "google"
        } else {
            "openai"
        }
    });
    if let Some(prov_name) = inferred {
        let key_raw = match prov_name {
            "anthropic" => anthropic_key.as_deref(),
            _ => openai_key.as_deref(),
        };
        if key_raw.is_some_and(looks_like_inline_secret) {
            tracing::warn!(tool = "aider", provider = %prov_name, "inline API key found in Aider config; skipping key value");
        }
        let manifest = find_manifest(manifests, prov_name);
        let api_key_env = key_raw
            .and_then(extract_env_ref)
            .or_else(|| manifest.map(|mf| mf.provider.api_key_env.clone()))
            .unwrap_or_default();
        let explicit_base = if prov_name == "openai" {
            openai_base
        } else {
            None
        };
        let confidence = if explicit_base.is_some() && !api_key_env.is_empty() {
            0.9
        } else {
            0.7
        };
        out.push(ProposedProvider {
            name: prov_name.to_string(),
            r#type: manifest
                .map(|mf| mf.provider.r#type)
                .unwrap_or(ProviderType::OpenAiCompatible),
            base_url: explicit_base
                .or_else(|| manifest.map(|mf| mf.provider.base_url.clone()))
                .unwrap_or_else(|| "https://api.openai.com/v1".into()),
            api_key_env,
            source: "aider_config",
            confidence,
            notes: vec![format!("from Aider model {}", model.unwrap_or_default())],
            masked_key: None,
            requires_config: false,
        });
    }
    Ok(out)
}

/// Extract providers from Codex CLI TOML (`~/.codex/config.toml`).
pub fn extract_codex(path: &Path, manifests: &[ProviderManifest]) -> Result<Vec<ProposedProvider>> {
    let raw = std::fs::read_to_string(path)?;
    let val: toml::Value = toml::from_str(&raw)?;
    let mut out = Vec::new();
    let Some(provs) = val.get("providers").and_then(toml::Value::as_table) else {
        return Ok(out);
    };
    for (name, entry) in provs {
        let Some(tbl) = entry.as_table() else {
            continue;
        };
        let manifest = find_manifest(manifests, name);
        let base_url = tbl
            .get("base_url")
            .and_then(toml::Value::as_str)
            .map(str::to_string);
        let api_key_env = tbl
            .get("env_key")
            .or_else(|| tbl.get("api_key_env"))
            .and_then(toml::Value::as_str)
            .map(str::to_string)
            .or_else(|| manifest.map(|mf| mf.provider.api_key_env.clone()))
            .unwrap_or_default();
        let confidence = if base_url.is_some() && !api_key_env.is_empty() {
            0.9
        } else if base_url.is_some() || manifest.is_some() {
            0.7
        } else {
            0.5
        };
        out.push(ProposedProvider {
            name: name.clone(),
            r#type: manifest
                .map(|mf| mf.provider.r#type)
                .unwrap_or(ProviderType::OpenAiCompatible),
            base_url: base_url
                .or_else(|| manifest.map(|mf| mf.provider.base_url.clone()))
                .unwrap_or_else(|| "https://api.openai.com/v1".into()),
            api_key_env,
            source: "codex_config",
            confidence,
            notes: vec!["extracted from Codex CLI config".into()],
            masked_key: None,
            requires_config: false,
        });
    }
    Ok(out)
}

/// Extract provider references from Claude Code `~/.claude/settings.json`.
/// Never extracts raw secret values from `env` — only env var names!
pub fn extract_claude_env(
    path: &Path,
    manifests: &[ProviderManifest],
) -> Result<Vec<ProposedProvider>> {
    let raw = std::fs::read_to_string(path)?;
    let root: JsonValue = serde_json::from_str(&raw)?;
    let Some(env) = root.get("env").and_then(JsonValue::as_object) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    if let Some(val) = env.get("ANTHROPIC_API_KEY").and_then(JsonValue::as_str) {
        if looks_like_inline_secret(val) {
            tracing::warn!(
                tool = "claude-code",
                "inline ANTHROPIC_API_KEY found in settings.json; refusing to extract secret value"
            );
            return Ok(out);
        }
    }
    if env.contains_key("ANTHROPIC_API_KEY") || env.contains_key("ANTHROPIC_BASE_URL") {
        let base_url = env
            .get("ANTHROPIC_BASE_URL")
            .and_then(JsonValue::as_str)
            .map(str::to_string)
            .or_else(|| find_manifest(manifests, "anthropic").map(|m| m.provider.base_url.clone()))
            .unwrap_or_else(|| "https://api.anthropic.com".into());
        out.push(ProposedProvider {
            name: "anthropic".into(),
            r#type: ProviderType::AnthropicCompatible,
            base_url,
            api_key_env: "ANTHROPIC_API_KEY".into(),
            source: "claude_config",
            confidence: 0.7,
            notes: vec!["env var reference from Claude Code settings.json".into()],
            masked_key: None,
            requires_config: false,
        });
    }
    Ok(out)
}

/// Extract providers from OpenCode JSON (`~/.opencode/config.json`).
pub fn extract_opencode(
    path: &Path,
    manifests: &[ProviderManifest],
) -> Result<Vec<ProposedProvider>> {
    let raw = std::fs::read_to_string(path)?;
    let root: JsonValue = serde_json::from_str(&raw)?;
    let mut out = Vec::new();
    let Some(provs) = root.get("providers").and_then(JsonValue::as_object) else {
        return Ok(out);
    };
    for (name, entry) in provs {
        if entry
            .get("apiKey")
            .and_then(JsonValue::as_str)
            .is_some_and(looks_like_inline_secret)
        {
            tracing::warn!(tool = "opencode", provider = %name, "inline API key found in OpenCode config; refusing to extract");
            continue;
        }
        let manifest = find_manifest(manifests, name);
        let base_url = entry
            .get("baseURL")
            .or_else(|| entry.get("base_url"))
            .and_then(JsonValue::as_str)
            .map(str::to_string);
        let api_key_env = entry
            .get("apiKey")
            .and_then(JsonValue::as_str)
            .and_then(extract_env_ref)
            .or_else(|| manifest.map(|mf| mf.provider.api_key_env.clone()))
            .unwrap_or_default();
        let confidence = if base_url.is_some() && !api_key_env.is_empty() {
            0.9
        } else {
            0.7
        };
        out.push(ProposedProvider {
            name: name.clone(),
            r#type: manifest
                .map(|mf| mf.provider.r#type)
                .unwrap_or(ProviderType::OpenAiCompatible),
            base_url: base_url
                .or_else(|| manifest.map(|mf| mf.provider.base_url.clone()))
                .unwrap_or_else(|| "https://api.openai.com/v1".into()),
            api_key_env,
            source: "opencode_config",
            confidence,
            notes: vec!["extracted from OpenCode config".into()],
            masked_key: None,
            requires_config: false,
        });
    }
    Ok(out)
}
