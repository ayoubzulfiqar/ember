use crate::config::Config;
use crate::util::{canonicalize_project_path, now_unix_nanos};
use anyhow::{bail, Result};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

/// Universal wrapper: sets standard proxy + ember env vars and execs the target binary.
pub fn run(command: &[String]) -> Result<()> {
    let Some((program, args)) = command.split_first() else {
        bail!("usage: ember wrap <command> [args...]");
    };

    let cfg = Config::load(None).unwrap_or_default();
    let proxy_url = format!("http://{}", cfg.server.bind);
    let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
    let proj = canonicalize_project_path(&cwd);
    let agent_name = Path::new(program)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| program.clone());

    let mut hasher = Sha256::new();
    hasher.update(proj.to_string_lossy().as_bytes());
    hasher.update(now_unix_nanos().to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    let session_id = hex::encode(&hasher.finalize()[..8]);

    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("ANTHROPIC_BASE_URL", &proxy_url)
        .env("OPENAI_BASE_URL", &proxy_url)
        .env("OPENAI_API_BASE", &proxy_url)
        .env("GEMINI_API_BASE", &proxy_url)
        .env("EMBER_PROJECT", proj.to_string_lossy().as_ref())
        .env("EMBER_AGENT", &agent_name)
        .env("EMBER_SESSION", &session_id);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        Err(anyhow::anyhow!("failed to exec '{program}': {err}"))
    }
    #[cfg(not(unix))]
    {
        let status = cmd.status()?;
        std::process::exit(status.code().unwrap_or(1));
    }
}
