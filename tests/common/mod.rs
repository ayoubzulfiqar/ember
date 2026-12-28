#![allow(dead_code)]

use ember::config::{Config, ConfigStore};
use ember::keepalive::KeepaliveRegistry;
use ember::proxy::handlers::AppState;
use ember::session::cache::SessionCache;
use ember::session::store::SqliteStore;
use ember::session::write_behind::WriteBehind;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

pub struct TestServer {
    pub addr: SocketAddr,
    pub base_url: String,
    pub state: AppState,
    pub client: reqwest::Client,
    _server_task: JoinHandle<()>,
    _wb_task: JoinHandle<()>,
}

impl TestServer {
    pub async fn start(config: Config, global_cfg_path: PathBuf, db_path: PathBuf) -> Self {
        let store = SqliteStore::new(&db_path).expect("open sqlite");
        Self::start_with_store(config, global_cfg_path, store).await
    }

    pub async fn start_in_memory(config: Config) -> Self {
        let store = SqliteStore::in_memory().expect("in-memory sqlite");
        let nonexistent = PathBuf::from("/tmp/ember-nonexistent-test-config.toml");
        Self::start_with_store(config, nonexistent, store).await
    }

    pub async fn start_with_store(
        config: Config,
        global_cfg_path: PathBuf,
        store: SqliteStore,
    ) -> Self {
        let config_store = Arc::new(ConfigStore::new(config.clone(), global_cfg_path));
        let session_ttl = config
            .storage
            .session_ttl_duration()
            .unwrap_or_else(|_| Duration::from_secs(3600));
        let cache = SessionCache::new(config.storage.cache_max_entries, session_ttl);
        let _ = cache.preload_recent(&store, Duration::from_secs(24 * 3600));
        let (write_behind, wb_task) = WriteBehind::spawn(store.clone(), true);
        let keepalive = KeepaliveRegistry::new();
        let client = reqwest::Client::builder().build().unwrap();

        let state = AppState {
            config: config_store,
            cache,
            store,
            write_behind,
            keepalive,
            gemini_cache: ember::providers::gemini::GeminiCacheRegistry::new(),
            warmth: ember::warmth::PrefixWarmthTracker::new(),
            predictor: ember::prediction::PausePredictor::new(),
            subagents: ember::subagent::SubagentTracker::new(),
            client: client.clone(),
            started_at: Instant::now(),
        };

        let app = ember::proxy::build(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });

        Self {
            addr,
            base_url: format!("http://{addr}"),
            state,
            client,
            _server_task: server_task,
            _wb_task: wb_task,
        }
    }
}
