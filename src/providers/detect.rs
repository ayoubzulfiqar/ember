use crate::providers::extractors::{self, ConfigSourceHit, ProposedProvider};
use crate::providers::manifest::{mask_api_key, ProviderManifest, ProviderType};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct DiscoveryReport {
    pub env_hits: Vec<ProposedProvider>,
    pub probe_hits: Vec<ProposedProvider>,
    pub config_hits: Vec<ConfigSourceHit>,
    pub proposals: Vec<ProposedProvider>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeOutcome {
    Available { model_count: Option<usize> },
    Unavailable,
    Ambiguous(String),
}

/// Phase B: Scan environment variables against manifests (names + masked preview only).
pub fn detect_from_env(
    manifests: &[ProviderManifest],
    env_map: &BTreeMap<String, String>,
) -> Vec<ProposedProvider> {
    let mut hits = Vec::new();
    let mut matched_generic_keys = HashSet::new();

    for m in manifests {
        // Order: primary api_key_env first, then api_key_env_alt, then any remaining detect.env_vars.
        let mut candidates: Vec<&str> = Vec::new();
        if !m.provider.api_key_env.is_empty() {
            candidates.push(&m.provider.api_key_env);
        }
        for alt in &m.provider.api_key_env_alt {
            if !candidates.contains(&alt.as_str()) {
                candidates.push(alt.as_str());
            }
        }
        for ev in &m.detect.env_vars {
            if !candidates.contains(&ev.as_str()) {
                candidates.push(ev.as_str());
            }
        }

        let present: Vec<(&str, &str)> = candidates
            .into_iter()
            .filter_map(|name| {
                env_map
                    .get(name)
                    .filter(|v| !v.trim().is_empty())
                    .map(|v| (name, v.as_str()))
            })
            .collect();

        if let Some((chosen_name, chosen_val)) = present.first() {
            if present.len() > 1 {
                let unused: Vec<&str> = present[1..].iter().map(|(k, _)| *k).collect();
                tracing::info!(
                    provider = %m.provider.name,
                    using = *chosen_name,
                    unused = %unused.join(", "),
                    "Multiple env vars found for provider"
                );
            }
            for (k, _) in &present {
                matched_generic_keys.insert((*k).to_string());
            }
            let mut notes = Vec::new();
            if m.provider.requires_config {
                notes.push(
                    m.provider
                        .notes
                        .clone()
                        .unwrap_or_else(|| "requires additional config".into()),
                );
            }
            hits.push(ProposedProvider {
                name: m.provider.name.clone(),
                r#type: m.provider.r#type,
                base_url: m.provider.base_url.clone(),
                api_key_env: (*chosen_name).to_string(),
                source: "env_var",
                confidence: if m.provider.requires_config { 0.7 } else { 1.0 },
                notes,
                masked_key: Some(mask_api_key(chosen_val)),
                requires_config: m.provider.requires_config,
            });
        }
    }

    // Phase B.3: generic fallback when base URL + API key env vars are set together.
    let generics = [
        (
            "custom-openai-1",
            "OPENAI_BASE_URL",
            "OPENAI_API_KEY",
            ProviderType::OpenAiCompatible,
        ),
        (
            "custom-anthropic-1",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_API_KEY",
            ProviderType::AnthropicCompatible,
        ),
        (
            "custom-gemini-1",
            "GEMINI_API_BASE",
            "GEMINI_API_KEY",
            ProviderType::GeminiCompatible,
        ),
    ];
    for (name, base_var, key_var, ptype) in generics {
        if let (Some(base_url), Some(api_val)) = (
            env_map.get(base_var).filter(|s| !s.trim().is_empty()),
            env_map.get(key_var).filter(|s| !s.trim().is_empty()),
        ) {
            if !matched_generic_keys.contains(key_var) || !base_url.is_empty() {
                let already_std = hits
                    .iter()
                    .any(|h| h.api_key_env == key_var && h.base_url == *base_url);
                if !already_std {
                    hits.push(ProposedProvider {
                        name: name.to_string(),
                        r#type: ptype,
                        base_url: base_url.clone(),
                        api_key_env: key_var.to_string(),
                        source: "env_var",
                        confidence: 0.9,
                        notes: vec![format!("generic fallback from {base_var} + {key_var}")],
                        masked_key: Some(mask_api_key(api_val)),
                        requires_config: false,
                    });
                }
            }
        }
    }

    hits
}

/// Phase C: Strictly localhost-only probing (`127.0.0.1:<port><path>`).
/// Never probes external IPs, never sends credentials, never retries.
pub async fn probe_localhost_manifests(manifests: &[ProviderManifest]) -> Vec<ProposedProvider> {
    let client = match reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    let mut seen_ports = HashSet::new();
    let mut hits = Vec::new();

    for m in manifests {
        for probe in &m.detect.probes {
            if !seen_ports.insert(probe.port) {
                continue;
            }
            let url = format!("http://127.0.0.1:{}{}", probe.port, probe.path);
            let outcome = probe_url(&client, &url, probe.timeout_ms, probe.expected_status).await;
            match outcome {
                ProbeOutcome::Available { model_count } => {
                    let mut notes = Vec::new();
                    if let Some(n) = model_count {
                        notes.push(format!("models: {n}"));
                    }
                    hits.push(ProposedProvider {
                        name: m.provider.name.clone(),
                        r#type: m.provider.r#type,
                        base_url: m.provider.base_url.clone(),
                        api_key_env: if m.provider.requires_api_key {
                            m.provider.api_key_env.clone()
                        } else {
                            String::new()
                        },
                        source: "probe",
                        confidence: 1.0,
                        notes,
                        masked_key: None,
                        requires_config: false,
                    });
                }
                ProbeOutcome::Ambiguous(reason) => {
                    tracing::warn!(provider = %m.provider.name, %url, %reason, "ambiguous probe response");
                }
                ProbeOutcome::Unavailable => {
                    tracing::debug!(provider = %m.provider.name, %url, "local probe unavailable");
                }
            }
        }
    }
    hits
}

/// Explicitly probe a user-supplied URL (`--probe URL` flag only).
pub async fn probe_explicit_url(raw_url: &str, timeout_ms: u32) -> Option<ProposedProvider> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let trimmed = raw_url.trim_end_matches('/');
    let probe_target = if trimmed.ends_with("/models")
        || trimmed.ends_with("/tags")
        || trimmed.ends_with("/health")
    {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/models")
    } else {
        format!("{trimmed}/v1/models")
    };
    let outcome = probe_url(&client, &probe_target, timeout_ms, 200).await;
    let base_url = if trimmed.ends_with("/v1") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/v1")
    };
    match outcome {
        ProbeOutcome::Available { model_count } => {
            let mut notes = vec![format!("probed {probe_target}")];
            if let Some(n) = model_count {
                notes.push(format!("models: {n}"));
            }
            Some(ProposedProvider {
                name: "custom-probed".into(),
                r#type: ProviderType::OpenAiCompatible,
                base_url,
                api_key_env: String::new(),
                source: "probe",
                confidence: 0.9,
                notes,
                masked_key: None,
                requires_config: false,
            })
        }
        _ => None,
    }
}

pub async fn probe_url(
    client: &reqwest::Client,
    url: &str,
    timeout_ms: u32,
    expected_status: u16,
) -> ProbeOutcome {
    let resp = match client
        .get(url)
        .timeout(Duration::from_millis(timeout_ms as u64))
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return ProbeOutcome::Unavailable,
    };
    if resp.status().as_u16() != expected_status {
        return ProbeOutcome::Unavailable;
    }
    let body = match resp.text().await {
        Ok(t) => t,
        Err(_) => return ProbeOutcome::Ambiguous("unreadable body".into()),
    };
    if body.trim().is_empty() {
        return ProbeOutcome::Ambiguous("empty response body".into());
    }
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&body) {
        if let Some(arr) = json.get("models").and_then(|v| v.as_array()) {
            return ProbeOutcome::Available {
                model_count: Some(arr.len()),
            };
        }
        if let Some(arr) = json.get("data").and_then(|v| v.as_array()) {
            return ProbeOutcome::Available {
                model_count: Some(arr.len()),
            };
        }
        if json.get("status").is_some() {
            return ProbeOutcome::Available { model_count: None };
        }
        return ProbeOutcome::Ambiguous("unexpected JSON structure".into());
    }
    if body.to_ascii_lowercase().contains("ok") {
        return ProbeOutcome::Available { model_count: None };
    }
    ProbeOutcome::Ambiguous("non-JSON response".into())
}

/// Check if a URL strictly points to localhost / 127.0.0.1 (used by safety audit tests).
pub fn is_localhost_url(url: &str) -> bool {
    reqwest::Url::parse(url)
        .ok()
        .is_some_and(|u| matches!(u.host_str(), Some("127.0.0.1") | Some("localhost")))
}

/// Run full discovery (env vars, optional localhost probes, optional config scraping).
pub async fn discover_all(
    manifests: &[ProviderManifest],
    do_env: bool,
    do_probe: bool,
    do_scrape: bool,
    explicit_probe_url: Option<&str>,
) -> DiscoveryReport {
    let env_map: BTreeMap<String, String> = if do_env {
        std::env::vars().collect()
    } else {
        BTreeMap::new()
    };
    let env_hits = if do_env {
        detect_from_env(manifests, &env_map)
    } else {
        Vec::new()
    };

    let mut probe_hits = if do_probe {
        probe_localhost_manifests(manifests).await
    } else {
        Vec::new()
    };
    if let Some(url) = explicit_probe_url {
        if let Some(hit) = probe_explicit_url(url, 1500).await {
            probe_hits.push(hit);
        }
    }

    let config_hits = if do_scrape {
        extractors::scrape_all_tools(manifests)
    } else {
        Vec::new()
    };

    // Merge into deduplicated proposal list (env > probe > config).
    let mut proposals: Vec<ProposedProvider> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut warnings = Vec::new();

    for p in env_hits.iter().chain(probe_hits.iter()) {
        if seen.insert(p.name.clone()) {
            proposals.push(p.clone());
        }
    }
    for hit in &config_hits {
        for p in &hit.providers {
            if seen.contains(&p.name) {
                warnings.push(format!(
                    "{} config also referenced: {} (already covered)",
                    hit.tool, p.name
                ));
                continue;
            }
            seen.insert(p.name.clone());
            if !p.api_key_env.is_empty()
                && std::env::var(&p.api_key_env)
                    .ok()
                    .filter(|v| !v.is_empty())
                    .is_none()
            {
                warnings.push(format!(
                    "{} is not set — {} will fail until you set it",
                    p.api_key_env, p.name
                ));
            }
            proposals.push(p.clone());
        }
    }

    DiscoveryReport {
        env_hits,
        probe_hits,
        config_hits,
        proposals,
        warnings,
    }
}
