pub use crate::capture::{redact_json_value, redact_sse};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

/// Export allowlisted token usage from a JSON or SSE capture.
pub fn redact(path: &Path) -> Result<()> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read capture file {}", path.display()))?;
    let is_sse = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sse"))
        || ["event:", "data:", ":"]
            .iter()
            .any(|marker| raw.starts_with(marker));

    if is_sse {
        print!("{}", redact_sse(&raw));
    } else {
        let mut value: Value = serde_json::from_str(&raw).context("invalid JSON capture file")?;
        redact_json_value(&mut value);
        println!("{}", serde_json::to_string_pretty(&value)?);
    }
    Ok(())
}
