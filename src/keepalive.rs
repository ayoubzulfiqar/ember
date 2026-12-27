use crate::config::Config;
use crate::cost;
use crate::providers::usage;
use crate::session::state::KeepaliveRecord;
use crate::session::write_behind::{StoreWrite, WriteBehind};
use crate::util::{now_unix_ms, strip_provider_prefix};
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeepaliveTaskInfo {
    pub session_id: String,
    pub model: String,
    pub scheduled_at_ms: i64,
    pub max_pings: u32,
}

struct ActiveKeepalive {
    token: CancellationToken,
    info: KeepaliveTaskInfo,
}

#[derive(Clone, Default)]
pub struct KeepaliveRegistry {
    tasks: Arc<DashMap<String, ActiveKeepalive>>,
}

impl KeepaliveRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancel any active keepalive loop for `session_id`.
    pub fn cancel(&self, session_id: &str) {
        if let Some((_, entry)) = self.tasks.remove(session_id) {
            entry.token.cancel();
        }
    }

    /// Cancel all active keepalives (used on graceful shutdown).
    pub fn cancel_all(&self) {
        let keys: Vec<String> = self.tasks.iter().map(|e| e.key().clone()).collect();
        for k in keys {
            self.cancel(&k);
        }
    }

    /// List currently scheduled keepalive tasks.
    pub fn active(&self) -> Vec<KeepaliveTaskInfo> {
        self.tasks.iter().map(|e| e.value().info.clone()).collect()
    }

    /// Cancel existing task and schedule a new Anthropic keepalive loop.
    #[allow(clippy::too_many_arguments)]
    pub fn schedule(
        &self,
        session_id: String,
        model: String,
        context_tokens: u64,
        system_prompt: Option<Value>,
        first_user_msg: Option<Value>,
        auth_header: Option<String>,
        api_key_header: Option<String>,
        cfg: Arc<Config>,
        client: reqwest::Client,
        write_behind: WriteBehind,
    ) {
        self.cancel(&session_id);

        if !cfg.keepalive.enabled {
            return;
        }
        if !cfg.keepalive.providers.iter().any(|p| p == "anthropic") {
            return;
        }
        if context_tokens < cfg.keepalive.min_session_tokens {
            return;
        }
        let Ok(window) = cfg.keepalive.window_duration() else {
            return;
        };
        if cfg.keepalive.max_pings == 0 {
            return;
        }

        let token = CancellationToken::new();
        let child_token = token.clone();
        let info = KeepaliveTaskInfo {
            session_id: session_id.clone(),
            model: model.clone(),
            scheduled_at_ms: now_unix_ms(),
            max_pings: cfg.keepalive.max_pings,
        };
        self.tasks.insert(
            session_id.clone(),
            ActiveKeepalive {
                token,
                info: info.clone(),
            },
        );

        let registry = self.clone();
        tokio::spawn(async move {
            let base = cfg
                .providers
                .anthropic
                .base_url
                .trim_end_matches('/')
                .to_string();
            let url = format!("{base}/v1/messages");
            let bare_model = strip_provider_prefix(&model).to_string();
            let mut body_obj = serde_json::Map::new();
            body_obj.insert("model".to_string(), Value::String(bare_model));
            body_obj.insert("max_tokens".to_string(), json!(1));
            if let Some(sys) = system_prompt {
                body_obj.insert("system".to_string(), sys);
            }
            if let Some(first) = first_user_msg {
                body_obj.insert("messages".to_string(), json!([first]));
            } else {
                body_obj.insert(
                    "messages".to_string(),
                    json!([{"role": "user", "content": "ping"}]),
                );
            }
            let payload = Value::Object(body_obj);

            for _ in 0..cfg.keepalive.max_pings {
                tokio::select! {
                    _ = child_token.cancelled() => {
                        break;
                    }
                    _ = tokio::time::sleep(window) => {}
                }

                let mut req = client.post(&url).json(&payload);
                if let Some(a) = &auth_header {
                    req = req.header("authorization", a);
                }
                if let Some(k) = &api_key_header {
                    req = req.header("x-api-key", k);
                }

                let (hit, cost_usd) = match req.send().await {
                    Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                        Ok(j) => {
                            let u = usage::parse_anthropic(&j).unwrap_or_default();
                            let c = cost::lookup_pricing(&cfg.pricing, &model)
                                .map(|p| cost::compute(u, &p).total_usd)
                                .unwrap_or(0.0);
                            (if u.cache_read_tokens > 0 { 1 } else { 0 }, c)
                        }
                        Err(_) => (-1, 0.0),
                    },
                    _ => (-1, 0.0),
                };

                if let Err(error) = write_behind
                    .push(StoreWrite::InsertKeepalive(KeepaliveRecord {
                        session_id: session_id.clone(),
                        ts: now_unix_ms(),
                        model: model.clone(),
                        cost_usd,
                        hit,
                    }))
                    .await
                {
                    tracing::warn!(%error, "failed to enqueue keepalive telemetry");
                }

                if hit == -1 {
                    break;
                }
            }

            // Only remove if our entry is still the current one.
            if let Some(current) = registry.tasks.get(&session_id) {
                if current.info.scheduled_at_ms == info.scheduled_at_ms {
                    drop(current);
                    registry.tasks.remove(&session_id);
                }
            }
        });
    }
}
