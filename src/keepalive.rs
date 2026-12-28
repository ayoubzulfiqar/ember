use crate::config::Config;
use crate::cost;
use crate::providers::usage;
use crate::session::cache::SessionCache;
use crate::session::state::{CachedSession, KeepaliveRecord};
use crate::session::write_behind::{StoreWrite, WriteBehind};
use crate::util::now_unix_nanos;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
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
    tasks: Arc<DashMap<String, Arc<ActiveKeepalive>>>,
}

impl KeepaliveRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self, session_id: &str) {
        if let Some((_, task)) = self.tasks.remove(session_id) {
            task.token.cancel();
        }
    }

    pub fn cancel_all(&self) {
        let keys: Vec<_> = self.tasks.iter().map(|entry| entry.key().clone()).collect();
        for key in keys {
            self.cancel(&key);
        }
    }

    pub fn active(&self) -> Vec<KeepaliveTaskInfo> {
        self.tasks
            .iter()
            .map(|entry| entry.value().info.clone())
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn schedule(
        &self,
        session: Arc<CachedSession>,
        generation: u64,
        model: String,
        context_tokens: u64,
        request: reqwest::RequestBuilder,
        cfg: Arc<Config>,
        ttl_nanos: u64,
        cache: SessionCache,
        writer: WriteBehind,
    ) {
        if context_tokens < cfg.keepalive.min_session_tokens || cfg.keepalive.max_pings == 0 {
            return;
        }
        let Ok(interval) = cfg.keepalive.window_duration() else {
            return;
        };
        let interval_nanos = interval.as_nanos().min(u128::from(u64::MAX)) as u64;
        let now = now_unix_nanos();
        if now.saturating_add(interval_nanos) >= session.warm_until.load(Ordering::Relaxed) {
            return;
        }
        let session_id = session.key.to_storage_id();
        let task = Arc::new(ActiveKeepalive {
            token: CancellationToken::new(),
            info: KeepaliveTaskInfo {
                session_id: session_id.clone(),
                model: model.clone(),
                scheduled_at_ms: (now / 1_000_000) as i64,
                max_pings: cfg.keepalive.max_pings,
            },
        });
        if let Some(previous) = self.tasks.insert(session_id.clone(), Arc::clone(&task)) {
            previous.token.cancel();
        }

        let registry = self.clone();
        let mut session_keepalive_cost = 0.0f64;
        let cost_warning_usd = cfg.keepalive.cost_warning_usd;
        tokio::spawn(async move {
            for _ in 0..cfg.keepalive.max_pings {
                let Some(request) = request.try_clone() else {
                    break;
                };
                tokio::select! {
                    biased;
                    () = task.token.cancelled() => break,
                    () = tokio::time::sleep(interval) => {}
                }
                let started = now_unix_nanos();
                let result = tokio::select! {
                    biased;
                    () = task.token.cancelled() => break,
                    result = ping(request) => result,
                };
                let _guard = cache.lock_session(&session_id).await;
                if task.token.is_cancelled()
                    || session.request_generation.load(Ordering::Relaxed) != generation
                {
                    break;
                }
                let (hit, cost_usd) = match result {
                    Some(tokens) => {
                        let price = cost::lookup_pricing(&cfg.pricing, &model);
                        let amount = price
                            .as_ref()
                            .map_or(0.0, |price| cost::compute(tokens, price).total_usd);
                        (i64::from(tokens.cache_read_tokens > 0), amount)
                    }
                    None => (-1, 0.0),
                };
                session_keepalive_cost += cost_usd;
                if cost_warning_usd > 0.0 && session_keepalive_cost > cost_warning_usd {
                    tracing::warn!(
                        session_id = %session_id,
                        model = %model,
                        keepalive_cost_usd = session_keepalive_cost,
                        threshold_usd = cost_warning_usd,
                        "session keepalive cost exceeded cost_warning_usd threshold in 5h window"
                    );
                }
                let mut writes = vec![StoreWrite::InsertKeepalive(KeepaliveRecord {
                    session_id: session_id.clone(),
                    ts: (started / 1_000_000) as i64,
                    model: model.clone(),
                    cost_usd,
                    hit,
                })];
                let warm_until = started.saturating_add(ttl_nanos);
                if hit == 1 {
                    let mut snapshot = session.snapshot();
                    snapshot.warm_until_unix = Some(warm_until.div_ceil(1_000_000_000) as i64);
                    writes.push(StoreWrite::UpsertSession(snapshot));
                }
                if let Err(error) = writer.push_batch(writes).await {
                    tracing::warn!(%error, "failed to enqueue keepalive telemetry");
                    break;
                }
                if hit != 1 {
                    break;
                }
                session.warm_until.fetch_max(warm_until, Ordering::Relaxed);
            }
            registry
                .tasks
                .remove_if(&session_id, |_, current| Arc::ptr_eq(current, &task));
        });
    }
}

/// Preserve the original cache prefix and use Anthropic's zero-output pre-warm request.
pub(crate) fn replay_body(bytes: &[u8]) -> Option<Value> {
    let mut body: Value = serde_json::from_slice(bytes).ok()?;
    let data = body.as_object_mut()?;
    let has_breakpoint = ["cache_control", "system", "tools", "messages"]
        .iter()
        .any(|key| {
            data.get(*key).is_some_and(|value| {
                if *key == "cache_control" {
                    value.get("type").and_then(Value::as_str) == Some("ephemeral")
                } else {
                    has_cache_control(value)
                }
            })
        });
    let unsupported = data
        .get("thinking")
        .and_then(|value| value.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| kind != "disabled")
        || data
            .get("output_config")
            .and_then(|value| value.get("format"))
            .is_some()
        || matches!(
            data.get("tool_choice")
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str),
            Some("tool" | "any")
        );
    if !has_breakpoint || unsupported {
        return None;
    }
    data.insert("max_tokens".into(), json!(0));
    data.insert("stream".into(), json!(false));
    Some(body)
}

fn has_cache_control(value: &Value) -> bool {
    match value {
        Value::Array(values) => values.iter().any(has_cache_control),
        Value::Object(fields) => {
            fields.get("cache_control").is_some_and(|control| {
                control.get("type").and_then(Value::as_str) == Some("ephemeral")
            }) || fields.get("content").is_some_and(has_cache_control)
        }
        _ => false,
    }
}

async fn ping(request: reqwest::RequestBuilder) -> Option<usage::Usage> {
    let response = request
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    usage::parse_anthropic(&response.json().await.ok()?)
}
