use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Parse a human-friendly duration string like "120s", "5m", "1h", "500ms", "7d".
pub fn parse_duration(s: &str) -> Result<Duration> {
    let s = s.trim();
    if s.is_empty() {
        bail!("empty duration string");
    }
    if let Some(ms) = s.strip_suffix("ms") {
        let v: u64 = ms
            .trim()
            .parse()
            .with_context(|| format!("invalid duration '{s}'"))?;
        return Ok(Duration::from_millis(v));
    }
    let (num_str, mult) = if let Some(n) = s.strip_suffix('s') {
        (n, 1u64)
    } else if let Some(n) = s.strip_suffix('m') {
        (n, 60u64)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3600u64)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86400u64)
    } else {
        bail!("invalid duration '{s}': expected suffix ms, s, m, h, or d");
    };
    let v: u64 = num_str
        .trim()
        .parse()
        .with_context(|| format!("invalid duration '{s}'"))?;
    Ok(Duration::from_secs(
        v.checked_mul(mult)
            .with_context(|| format!("duration overflow in '{s}'"))?,
    ))
}

/// Format a Duration cleanly (e.g. "120s", "5m", "1h", "500ms").
pub fn format_duration(d: Duration) -> String {
    let secs = d.as_secs();
    let millis = d.subsec_millis();
    if millis != 0 {
        return format!("{}ms", d.as_millis());
    }
    if secs > 0 && secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs > 0 && secs.is_multiple_of(60) && secs >= 60 && secs != 120 && secs != 300 {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// Expand leading `~/` to the user's home directory.
pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    } else if path == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    }
    PathBuf::from(path)
}

/// Expand `${VAR}` if the entire string is an env var reference.
/// Returns `None` if the env var is unset or empty.
pub fn resolve_env_ref(val: &str) -> Option<String> {
    let trimmed = val.trim();
    if let Some(inner) = trimmed.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
        std::env::var(inner).ok().filter(|v| !v.is_empty())
    } else if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Canonicalize a path if it exists; otherwise normalize lexically and strip trailing slash.
/// Strips Windows extended-length `\\?\` prefix for clean display and consistent hashing.
pub fn canonicalize_project_path(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return strip_windows_verbatim_prefix(canon);
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let s = abs.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() {
        PathBuf::from("/")
    } else {
        PathBuf::from(trimmed)
    }
}

/// Strip Windows `\\?\` canonicalization prefix when present.
pub fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

/// Default ember home directory: `~/.ember`.
pub fn ember_home() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ember")
}

/// Default config path: `~/.ember/default-config.toml`.
pub fn default_config_path() -> PathBuf {
    ember_home().join("default-config.toml")
}

/// Default PID file path: `~/.ember/ember.pid`.
pub fn pid_file_path() -> PathBuf {
    ember_home().join("ember.pid")
}

/// Current unix timestamp in milliseconds.
pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// Current unix timestamp in nanoseconds.
pub fn now_unix_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
}

/// Estimate token count from text length (rough chars / 4).
pub fn estimate_tokens(text: &str) -> u64 {
    (text.len() as u64).div_ceil(4)
}

/// Infer provider prefix from a model string (e.g. "anthropic/claude-sonnet-4-5" -> "anthropic").
pub fn infer_provider(model: &str) -> &str {
    if let Some((prefix, _)) = model.split_once('/') {
        return prefix;
    }
    let lower = model.to_ascii_lowercase();
    if lower.starts_with("claude") {
        "anthropic"
    } else if lower.starts_with("gemini") {
        "gemini"
    } else {
        "openai"
    }
}

/// Ensure a model string has a `provider/` prefix using `default_provider`.
pub fn normalize_model_name(model: &str, default_provider: &str) -> String {
    if model.contains('/') {
        model.to_string()
    } else {
        format!("{default_provider}/{model}")
    }
}

/// Strip the `provider/` prefix when forwarding to the upstream provider API.
pub fn strip_provider_prefix(model: &str) -> &str {
    match model.split_once('/') {
        Some((_prov, bare)) => bare,
        None => model,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_duration() {
        assert_eq!(parse_duration("120s").unwrap(), Duration::from_secs(120));
        assert_eq!(parse_duration("5m").unwrap(), Duration::from_secs(300));
        assert_eq!(parse_duration("1h").unwrap(), Duration::from_secs(3600));
        assert_eq!(parse_duration("7d").unwrap(), Duration::from_secs(604800));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert!(parse_duration("").is_err());
        assert!(parse_duration("120").is_err());
        assert!(parse_duration("abc").is_err());
        assert!(parse_duration("10x").is_err());
    }

    #[test]
    fn test_infer_and_strip_model() {
        assert_eq!(infer_provider("gemini/helium"), "gemini");
        assert_eq!(infer_provider("claude-sonnet-4-5"), "anthropic");
        assert_eq!(infer_provider("gpt-4o"), "openai");
        assert_eq!(strip_provider_prefix("gemini/helium"), "helium");
        assert_eq!(strip_provider_prefix("gpt-4o"), "gpt-4o");
        assert_eq!(normalize_model_name("helium", "gemini"), "gemini/helium");
        assert_eq!(
            normalize_model_name("gemini/helium", "openai"),
            "gemini/helium"
        );
    }
}
