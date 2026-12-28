use crate::config::{watch, ConfigStore};
use crate::keepalive::KeepaliveRegistry;
use crate::proxy::handlers::AppState;
use crate::session::cache::SessionCache;
use crate::session::store::SqliteStore;
use crate::session::write_behind::WriteBehind;
use crate::util::{now_unix_nanos, pid_file_path};
use anyhow::Result;
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

pub async fn run_serve(bind: Option<String>, config_path: Option<PathBuf>) -> Result<()> {
    let started = Instant::now();
    let config_store = Arc::new(ConfigStore::load_global(config_path.as_deref())?);
    let cfg = config_store.load();
    let bind_addr = bind.unwrap_or_else(|| cfg.server.bind.clone());
    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    let require_proxy_token = !listener.local_addr()?.ip().is_loopback();
    if require_proxy_token && cfg.server.resolved_proxy_token().is_none() {
        anyhow::bail!("a non-loopback bind requires server.proxy_token or EMBER_PROXY_TOKEN");
    }

    let store = SqliteStore::new(&cfg.storage.resolved_path())?;
    let session_ttl = cfg
        .storage
        .session_ttl_duration()
        .unwrap_or_else(|_| Duration::from_secs(3600));
    let cache = SessionCache::new(cfg.storage.cache_max_entries, session_ttl);

    // Preload active sessions from the last 24h into memory.
    let preloaded = cache
        .preload_recent(&store, Duration::from_secs(24 * 3600))
        .unwrap_or(0);
    tracing::debug!(preloaded, "preloaded recent sessions into DashMap");

    let (write_behind, mut wb_handle) = WriteBehind::spawn(store.clone(), cfg.storage.durable);
    let keepalive = KeepaliveRegistry::new();
    let gemini_cache = crate::providers::gemini::GeminiCacheRegistry::new();
    let warmth = crate::warmth::PrefixWarmthTracker::new();
    let _ = warmth.preload(&store, crate::util::now_unix_ms());
    let predictor = crate::prediction::PausePredictor::new();
    let subagents = crate::subagent::SubagentTracker::new();
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(90))
        .build()?;

    let _watcher = watch::start_watcher(Arc::clone(&config_store), vec![config_store.path()]);

    // Background session TTL + Gemini explicit cache + response cache + prefix warmth sweep (every 60s).
    let sweep_cache = cache.clone();
    let sweep_gemini = gemini_cache.clone();
    let sweep_warmth = warmth.clone();
    let sweep_store = store.clone();
    let sweep_client = client.clone();
    let sweep_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            let now = now_unix_nanos();
            let now_ms = (now / 1_000_000) as i64;
            sweep_cache.sweep(now);
            sweep_warmth.sweep_expired(now_ms);
            sweep_gemini.cleanup_expired(&sweep_client, now).await;
            let st = sweep_store.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = crate::response_cache::sweep_expired(&st, now_ms);
            })
            .await;
        }
    });

    // Background TTL learning + anomaly detection (every 5 minutes).
    let bg_store = store.clone();
    let bg_cfg = Arc::clone(&config_store);
    let bg_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(300));
        interval.tick().await; // skip immediate first tick on cold start
        loop {
            interval.tick().await;
            let st = bg_store.clone();
            let cfg_snap = bg_cfg.load();
            let now_ms = crate::util::now_unix_ms();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = crate::ttl_learning::run_learning_cycle(
                    &st,
                    &cfg_snap.ttl_learning,
                    None,
                    now_ms,
                );
                let _ = crate::anomalies::detect_and_store(&st, now_ms);
            })
            .await;
        }
    });

    let state = AppState {
        config: config_store,
        cache: cache.clone(),
        store,
        write_behind: write_behind.clone(),
        keepalive: keepalive.clone(),
        gemini_cache,
        warmth,
        predictor,
        subagents,
        client,
        started_at: started,
    };

    let app = crate::proxy::build_with_proxy_auth(state, require_proxy_token);

    let pid_path = pid_file_path();
    if let Some(parent) = pid_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&pid_path, std::process::id().to_string());

    println!(
        "ember ready in {}ms (PID: {}, bind: {})",
        started.elapsed().as_millis(),
        std::process::id(),
        bind_addr
    );

    let serve_result = {
        let shutdown = CancellationToken::new();
        let server = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(shutdown.clone().cancelled_owned())
        .into_future();
        tokio::pin!(server);
        tokio::select! {
            result = &mut server => result,
            () = shutdown_signal() => {
                shutdown.cancel();
                match tokio::time::timeout(Duration::from_secs(30), &mut server).await {
                    Ok(result) => result,
                    Err(_) => {
                        tracing::warn!("HTTP requests exceeded the graceful shutdown deadline");
                        Ok(())
                    }
                }
            }
        }
    };

    keepalive.cancel_all();
    sweep_task.abort();
    bg_task.abort();
    if tokio::time::timeout(Duration::from_secs(5), async {
        write_behind.shutdown().await?;
        (&mut wb_handle).await?;
        Ok::<_, anyhow::Error>(())
    })
    .await
    .is_err()
    {
        wb_handle.abort();
        tracing::warn!("telemetry writer exceeded the shutdown deadline");
    }
    let _ = std::fs::remove_file(&pid_path);
    Ok(serve_result?)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

pub fn run_stop() -> Result<()> {
    let pid_path = pid_file_path();
    if !pid_path.exists() {
        println!(
            "ember is not running (no PID file at {}).",
            pid_path.display()
        );
        return Ok(());
    }
    let pid_str = std::fs::read_to_string(&pid_path)?;
    let pid: i32 = pid_str.trim().parse().unwrap_or(0);
    if pid > 0 {
        #[cfg(unix)]
        {
            let status = std::process::Command::new("kill")
                .arg("-TERM")
                .arg(pid.to_string())
                .status();
            match status {
                Ok(s) if s.success() => println!("Sent SIGTERM to ember (PID {pid})."),
                _ => println!("Could not signal PID {pid}; removing stale PID file."),
            }
        }
        #[cfg(not(unix))]
        {
            println!("Please stop ember PID {pid} manually.");
        }
    }
    let _ = std::fs::remove_file(&pid_path);
    Ok(())
}

pub async fn run_status(config_path: Option<&Path>) -> Result<()> {
    let pid_path = pid_file_path();
    let pid = std::fs::read_to_string(&pid_path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok());
    let cfg = crate::config::Config::load(config_path)?;
    let url = format!("http://{}/_ember/health", cfg.server.bind);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()?;
    match super::admin_request(client.get(&url), &cfg.server)
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let body = resp.text().await.unwrap_or_default();
            println!(
                "ember is running (PID: {}, bind: {}) {}",
                pid.map(|p| p.to_string())
                    .unwrap_or_else(|| "unknown".into()),
                cfg.server.bind,
                body
            );
        }
        _ => {
            println!("ember is not responding at {}", cfg.server.bind);
        }
    }
    Ok(())
}

pub fn run_daemon(action: &str) -> Result<()> {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ember"));
    #[cfg(target_os = "linux")]
    {
        let unit_dir = crate::util::expand_tilde("~/.config/systemd/user");
        let unit_path = unit_dir.join("ember.service");
        match action {
            "install" => {
                std::fs::create_dir_all(&unit_dir)?;
                let unit = format!(
                    "[Unit]\nDescription=Ember LLM Prompt-Cache Economics Proxy\nAfter=network.target\n\n[Service]\nExecStart={} serve\nRestart=on-failure\nRestartSec=2\n\n[Install]\nWantedBy=default.target\n",
                    exe.display()
                );
                std::fs::write(&unit_path, unit)?;
                println!("Installed systemd user unit at {}", unit_path.display());
                println!(
                    "Run: systemctl --user daemon-reload && systemctl --user enable --now ember"
                );
            }
            "uninstall" => {
                if unit_path.exists() {
                    std::fs::remove_file(&unit_path)?;
                    println!("Removed {}", unit_path.display());
                } else {
                    println!("No systemd unit found at {}", unit_path.display());
                }
            }
            "start" | "stop" | "status" => {
                let status = std::process::Command::new("systemctl")
                    .args(["--user", action, "ember"])
                    .status()?;
                if !status.success() {
                    anyhow::bail!("systemctl --user {action} ember failed");
                }
            }
            other => anyhow::bail!("unknown daemon action '{other}'"),
        }
    }
    #[cfg(target_os = "macos")]
    {
        let plist_dir = crate::util::expand_tilde("~/Library/LaunchAgents");
        let plist_path = plist_dir.join("dev.ember.proxy.plist");
        match action {
            "install" => {
                std::fs::create_dir_all(&plist_dir)?;
                let plist = format!(
                    "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>dev.ember.proxy</string>\n<key>ProgramArguments</key><array><string>{}</string><string>serve</string></array>\n<key>RunAtLoad</key><true/>\n<key>KeepAlive</key><true/>\n</dict></plist>\n",
                    exe.display()
                );
                std::fs::write(&plist_path, plist)?;
                println!("Installed launchd plist at {}", plist_path.display());
                println!("Run: launchctl load {}", plist_path.display());
            }
            "uninstall" => {
                if plist_path.exists() {
                    std::fs::remove_file(&plist_path)?;
                    println!("Removed {}", plist_path.display());
                }
            }
            "start" => {
                let _ = std::process::Command::new("launchctl")
                    .args(["load", &plist_path.to_string_lossy()])
                    .status()?;
            }
            "stop" => {
                let _ = std::process::Command::new("launchctl")
                    .args(["unload", &plist_path.to_string_lossy()])
                    .status()?;
            }
            "status" => {
                let _ = std::process::Command::new("launchctl")
                    .args(["list", "dev.ember.proxy"])
                    .status()?;
            }
            other => anyhow::bail!("unknown daemon action '{other}'"),
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = exe;
        println!(
            "Daemon management for '{action}' is supported on Linux (systemd) and macOS (launchd)."
        );
    }
    Ok(())
}
