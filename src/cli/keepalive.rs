use crate::config::Config;
use anyhow::Result;
use std::time::Duration;

pub async fn status() -> Result<()> {
    let cfg = Config::load(None)?;
    let url = format!("http://{}/_ember/keepalive", cfg.server.bind);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    match super::admin_request(client.get(&url), &cfg.server)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let v: serde_json::Value = resp.json().await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        _ => {
            println!("Keepalive config (daemon not reachable):");
            println!("  enabled:            {}", cfg.keepalive.enabled);
            println!("  providers:          {:?}", cfg.keepalive.providers);
            println!("  window:             {}", cfg.keepalive.window);
            println!("  max_pings:          {}", cfg.keepalive.max_pings);
            println!("  min_session_tokens: {}", cfg.keepalive.min_session_tokens);
        }
    }
    Ok(())
}
