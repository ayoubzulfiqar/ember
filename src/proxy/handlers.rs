use crate::agents::detect;
use crate::config::{ConfigStore, EffectiveConfig};
use crate::cost;
use crate::keepalive::KeepaliveRegistry;
use crate::prediction::PausePredictor;
use crate::providers::anthropic::AnthropicProvider;
use crate::providers::gemini::{
    self, GeminiCacheRegistry, GeminiExplicitCacheEntry, GeminiProvider,
};
use crate::providers::openai::OpenAiProvider;
use crate::providers::usage::Usage;
use crate::providers::Provider;
use crate::proxy::access::{token_matches, ProjectAccess};
use crate::proxy::errors::ProxyError;
use crate::proxy::headers::*;
use crate::proxy::sse;
use crate::report;
use crate::response_cache::{self, Cacheability};
use crate::router::{self, RouteDecision};
use crate::session::cache::SessionCache;
use crate::session::derive;
use crate::session::key::{resolve_agent, resolve_project, SessionKey};
use crate::session::state::{AccountingStatus, CompactionRecord, TurnRecord};
use crate::session::store::SqliteStore;
use crate::session::write_behind::{StoreWrite, WriteBehind};
use crate::subagent::SubagentTracker;
use crate::util::{
    format_duration, infer_provider, normalize_model_name, now_unix_ms, now_unix_nanos,
    parse_duration, strip_provider_prefix,
};
use crate::warmth::{self, PrefixWarmthTracker};
use crate::{capture, compaction, prewarm};
use axum::body::{Body, Bytes};
use axum::extract::{ConnectInfo, OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ConfigStore>,
    pub cache: SessionCache,
    pub store: SqliteStore,
    pub write_behind: WriteBehind,
    pub keepalive: KeepaliveRegistry,
    pub gemini_cache: GeminiCacheRegistry,
    pub warmth: PrefixWarmthTracker,
    pub predictor: PausePredictor,
    pub subagents: SubagentTracker,
    pub client: reqwest::Client,
    pub started_at: Instant,
}

#[derive(Debug, Deserialize)]
pub struct SessionsQuery {
    pub since: Option<String>,
    pub agent: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Deserialize)]
pub struct AttributionQuery {
    pub since: Option<String>,
    pub group_by: Option<String>,
}

pub async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}

fn check_admin_auth(
    state: &AppState,
    headers: &HeaderMap,
    connect_info: Option<&ConnectInfo<SocketAddr>>,
) -> Result<(), ProxyError> {
    let cfg = state.config.load();
    if let Some(expected) = cfg.server.resolved_admin_token() {
        let auth = get_header_ci(headers, "authorization").unwrap_or("");
        let bearer = auth.strip_prefix("Bearer ").unwrap_or("");
        if !token_matches(&expected, bearer) {
            return Err(ProxyError::Unauthorized);
        }
        return Ok(());
    }
    if cfg.server.admin_token.is_some()
        || !connect_info.is_some_and(|ConnectInfo(addr)| addr.ip().is_loopback())
    {
        return Err(ProxyError::Unauthorized);
    }
    Ok(())
}

// ============================================================
// Management endpoints
// ============================================================

pub async fn mgmt_health(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let uptime_ms = state.started_at.elapsed().as_millis() as u64;
    Ok((
        StatusCode::OK,
        Json(json!({ "status": "ok", "uptime_ms": uptime_ms })),
    ))
}

pub async fn mgmt_status(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let uptime_ms = state.started_at.elapsed().as_millis() as u64;
    let active_sessions = state
        .cache
        .active_since(now_unix_nanos(), Duration::from_secs(300));
    let since_1h = now_unix_ms().saturating_sub(3600 * 1000);
    let store = state.store.clone();
    let traffic = tokio::task::spawn_blocking(move || store.query_traffic_summary(since_1h))
        .await
        .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "uptime_ms": uptime_ms,
        "config_path": state.config.path().to_string_lossy(),
        "active_sessions": active_sessions,
        "traffic_1h": traffic,
    })))
}

pub async fn mgmt_version(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "git_sha": option_env!("EMBER_GIT_SHA").unwrap_or("unknown"),
            "build_time": option_env!("EMBER_BUILD_TIME").unwrap_or("unknown"),
        })),
    ))
}

pub async fn mgmt_projects_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let store = state.store.clone();
    let projects = tokio::task::spawn_blocking(move || store.query_projects())
        .await
        .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(projects))
}

pub async fn mgmt_project_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let store = state.store.clone();
    let proj = tokio::task::spawn_blocking(move || store.query_project(&hash))
        .await
        .map_err(|e| ProxyError::Internal(e.into()))??;
    match proj {
        Some(p) => Ok(Json(p)),
        None => Err(ProxyError::NotFound("project not found".into())),
    }
}

pub async fn mgmt_sessions_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
    Query(q): Query<SessionsQuery>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let since_ms = match q.since.as_deref() {
        Some(s) => {
            let d = parse_duration(s).map_err(|e| ProxyError::BadRequest(e.to_string()))?;
            Some(now_unix_ms().saturating_sub(d.as_millis() as i64))
        }
        None => None,
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let agent = q.agent;
    let store = state.store.clone();
    let sessions = tokio::task::spawn_blocking(move || {
        store.query_sessions(Some(&hash), agent.as_deref(), since_ms, limit, offset)
    })
    .await
    .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(sessions))
}

fn check_project_session(hash: &str, id: &str) -> Result<(), ProxyError> {
    if id
        .split_once(':')
        .is_some_and(|(project, _)| project == hash)
    {
        Ok(())
    } else {
        Err(ProxyError::NotFound("session not found".into()))
    }
}

pub async fn mgmt_session_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path((hash, id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    check_project_session(&hash, &id)?;
    let store = state.store.clone();
    let id_clone = id.clone();
    let res = tokio::task::spawn_blocking(move || {
        let session = store.load_session(&id_clone)?;
        let turns = store.query_session_turns(&id_clone, 50)?;
        let compactions = store.query_session_compactions(&id_clone)?;
        let keepalives = store.query_session_keepalives(&id_clone)?;
        anyhow::Ok((session, turns, compactions, keepalives))
    })
    .await
    .map_err(|e| ProxyError::Internal(e.into()))??;

    let Some(session) = res.0 else {
        return Err(ProxyError::NotFound("session not found".into()));
    };
    Ok(Json(json!({
        "session": session,
        "turns": res.1,
        "compactions": res.2,
        "keepalives": res.3,
    })))
}

pub async fn mgmt_session_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path((hash, id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    check_project_session(&hash, &id)?;
    let _guard = state.cache.lock_session(&id).await;
    state.keepalive.cancel(&id);
    let deleted = state.write_behind.delete_session(id.clone()).await?;
    if let Some(cached) = state.cache.get_by_storage_id(&id) {
        state.cache.remove(&cached.key);
    }
    if !deleted {
        return Err(ProxyError::NotFound("session not found".into()));
    }
    Ok(Json(json!({ "deleted": true })))
}

pub async fn mgmt_session_cost(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path((hash, id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    check_project_session(&hash, &id)?;
    let store = state.store.clone();
    let cost_report = tokio::task::spawn_blocking(move || report::session_cost(&store, &id))
        .await
        .map_err(|e| ProxyError::Internal(e.into()))??;
    match cost_report {
        Some(c) => Ok(Json(c)),
        None => Err(ProxyError::NotFound("session not found".into())),
    }
}

pub async fn mgmt_session_last_turn(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    if let Some(s) = state.cache.get_by_storage_id(&id) {
        let accounting = *s.last_accounting.read();
        if accounting != AccountingStatus::Legacy {
            let measured = accounting == AccountingStatus::Measured;
            return Ok(Json(json!({
                "session_id": id,
                "cost_usd": measured.then(|| f64::from_bits(s.last_turn_cost_usd.load(Ordering::Relaxed))),
                "cold_miss_usd": measured.then(|| f64::from_bits(s.last_turn_cold_miss_usd.load(Ordering::Relaxed))),
                "accounting_status": accounting,
                "compacted": s.last_compacted.load(Ordering::Relaxed),
                "turn_count": s.turn_count(),
                "context_tokens": (accounting != AccountingStatus::MissingUsage).then(|| s.context_tokens()),
            })));
        }
    }
    let store = state.store.clone();
    let turns = tokio::task::spawn_blocking(move || store.query_session_turns(&id, 1))
        .await
        .map_err(|e| ProxyError::Internal(e.into()))??;
    match turns.first() {
        Some(t) => Ok(Json(json!({
            "session_id": t.session_id,
            "cost_usd": matches!(t.accounting_status, AccountingStatus::Measured | AccountingStatus::Legacy).then_some(t.cost_usd),
            "cold_miss_usd": matches!(t.accounting_status, AccountingStatus::Measured | AccountingStatus::Legacy).then_some(t.cold_miss_usd),
            "accounting_status": t.accounting_status,
            "compacted": t.compacted,
            "model_used": t.model_used,
            "input_tokens": t.input_tokens,
            "cache_read_tokens": t.cache_read_tokens,
            "output_tokens": t.output_tokens,
        }))),
        None => Err(ProxyError::NotFound("session not found".into())),
    }
}

pub async fn mgmt_attribution(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
    Query(q): Query<AttributionQuery>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let since = match q.since.as_deref() {
        Some(s) => parse_duration(s).map_err(|e| ProxyError::BadRequest(e.to_string()))?,
        None => Duration::from_secs(5 * 3600),
    };
    let group_by = q.group_by.unwrap_or_else(|| "pause_bucket".to_string());
    let now_ms = now_unix_ms();
    let store = state.store.clone();

    match group_by.as_str() {
        "pause_bucket" => {
            let rows = tokio::task::spawn_blocking(move || {
                report::attribution_pause_bucket(&store, &hash, since, now_ms)
            })
            .await
            .map_err(|e| ProxyError::Internal(e.into()))??;
            let total_usd: f64 = rows.iter().map(|r| r.total_usd).sum();
            let cold_miss_usd: f64 = rows.iter().map(|r| r.cold_miss_usd).sum();
            let cold_miss_pct = if total_usd > 0.0 {
                (cold_miss_usd / total_usd) * 100.0
            } else {
                0.0
            };
            Ok(Json(json!({
                "group_by": "pause_bucket",
                "rows": rows,
                "total_usd": total_usd,
                "cold_miss_usd": cold_miss_usd,
                "cold_miss_pct": cold_miss_pct,
            })))
        }
        "model" => {
            let rows = tokio::task::spawn_blocking(move || {
                report::attribution_by_model(&store, &hash, since, now_ms)
            })
            .await
            .map_err(|e| ProxyError::Internal(e.into()))??;
            Ok(Json(json!({ "group_by": "model", "rows": rows })))
        }
        "session" => {
            let rows = tokio::task::spawn_blocking(move || {
                report::attribution_by_session(&store, &hash, since, now_ms)
            })
            .await
            .map_err(|e| ProxyError::Internal(e.into()))??;
            Ok(Json(json!({ "group_by": "session", "rows": rows })))
        }
        other => Err(ProxyError::BadRequest(format!(
            "unsupported group_by '{other}' (expected pause_bucket, model, or session)"
        ))),
    }
}

pub async fn mgmt_agents_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let cwd = std::env::current_dir().unwrap_or_default();
    Ok(Json(detect::detect_all(&cwd)))
}

pub async fn mgmt_ttl_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let config = state.config.load_effective();
    let reg = &config.ttl;
    let models: Vec<Value> = reg
        .entries()
        .into_iter()
        .map(|(pat, dur)| {
            json!({ "pattern": pat, "ttl": format_duration(dur), "seconds": dur.as_secs() })
        })
        .collect();
    Ok(Json(json!({
        "enabled": reg.is_enabled(),
        "default": format_duration(reg.default_ttl()),
        "models": models,
    })))
}

pub async fn mgmt_keepalive_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let cfg = state.config.load();
    Ok(Json(json!({
        "enabled": cfg.keepalive.enabled,
        "window": cfg.keepalive.window,
        "max_pings": cfg.keepalive.max_pings,
        "min_session_tokens": cfg.keepalive.min_session_tokens,
        "active": state.keepalive.active(),
    })))
}

pub async fn mgmt_config_get(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let cfg = state.config.load().redacted();
    Ok(Json(cfg))
}

#[derive(Debug, Deserialize)]
pub struct PageQuery {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub async fn mgmt_response_cache_stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let now_ms = now_unix_ms();
    let store = state.store.clone();
    let stats =
        tokio::task::spawn_blocking(move || store.query_response_cache_stats(Some(&hash), now_ms))
            .await
            .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(stats))
}

pub async fn mgmt_response_cache_entries(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
    Query(q): Query<PageQuery>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0).max(0);
    let store = state.store.clone();
    let entries = tokio::task::spawn_blocking(move || {
        store.list_response_cache_entries(&hash, limit, offset)
    })
    .await
    .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(entries))
}

pub async fn mgmt_response_cache_clear(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let store = state.store.clone();
    let deleted = tokio::task::spawn_blocking(move || store.clear_response_cache(&hash))
        .await
        .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(json!({ "deleted": deleted })))
}

pub async fn mgmt_response_cache_delete(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path((hash, id)): Path<(String, i64)>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let store = state.store.clone();
    let deleted = tokio::task::spawn_blocking(move || store.delete_response_cache_entry(&hash, id))
        .await
        .map_err(|e| ProxyError::Internal(e.into()))??;
    if !deleted {
        return Err(ProxyError::NotFound("cache entry not found".into()));
    }
    Ok(Json(json!({ "deleted": true })))
}

pub async fn mgmt_response_cache_replay(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path((hash, id)): Path<(String, i64)>,
) -> Result<Response, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let now_ms = now_unix_ms();
    let store = state.store.clone();
    let entry = tokio::task::spawn_blocking(move || {
        response_cache::lookup_by_id(&store, &hash, id, now_ms)
    })
    .await
    .map_err(|e| ProxyError::Internal(e.into()))??;
    let Some(entry) = entry else {
        return Err(ProxyError::NotFound(
            "cache entry not found or expired".into(),
        ));
    };
    let cache_hdr = if entry.streaming_collapsed {
        "hit-streaming-collapsed"
    } else {
        "hit"
    };
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json")
        .header(X_EMBER_RESPONSE_CACHE, cache_hdr)
        .header(X_EMBER_COST_USD, "0.00")
        .body(Body::from(entry.response_blob))
        .map_err(|e| ProxyError::Internal(e.into()))
}

pub async fn mgmt_prefix_warmth_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let now_ms = now_unix_ms();
    let store = state.store.clone();
    let rows =
        tokio::task::spawn_blocking(move || store.query_project_prefix_warmth(&hash, now_ms))
            .await
            .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(rows))
}

pub async fn mgmt_prefix_warmth_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path(hash): Path<String>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let now_ms = now_unix_ms();
    let store = state.store.clone();
    let rows =
        tokio::task::spawn_blocking(move || store.query_prefix_warmth_summary(Some(&hash), now_ms))
            .await
            .map_err(|e| ProxyError::Internal(e.into()))??;
    Ok(Json(rows))
}

pub async fn mgmt_prefix_warmth_detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    connect_info: Option<ConnectInfo<SocketAddr>>,
    Path((hash, prefix_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ProxyError> {
    check_admin_auth(&state, &headers, connect_info.as_ref())?;
    let store = state.store.clone();
    let detail =
        tokio::task::spawn_blocking(move || warmth::query_prefix_detail(&store, &hash, &prefix_id))
            .await
            .map_err(|e| ProxyError::Internal(e.into()))??;
    match detail {
        Some(v) => Ok(Json(v)),
        None => Err(ProxyError::NotFound("prefix not found".into())),
    }
}

// ============================================================
// Proxy endpoints
// ============================================================

struct ProxyUpstream {
    id: String,
    adapter: Arc<dyn Provider>,
    global: Arc<EffectiveConfig>,
}

impl ProxyUpstream {
    fn supports_routing_to(&self, model: &str) -> bool {
        match model.split_once('/') {
            Some((namespace, model)) => namespace == self.id && !model.is_empty(),
            None => self.id == self.adapter.name() && infer_provider(model) == self.id,
        }
    }
}

fn resolve_provider_adapter(
    global: Arc<EffectiveConfig>,
    headers: &HeaderMap,
    protocol: &str,
) -> Result<ProxyUpstream, ProxyError> {
    let name = get_header_ci(headers, X_EMBER_PROVIDER)
        .map(str::trim)
        .unwrap_or(protocol);
    let endpoint = global
        .config
        .providers
        .get(name)
        .ok_or_else(|| ProxyError::BadRequest("unknown upstream provider".into()))?;
    if endpoint.adapter_kind(protocol) != protocol {
        return Err(ProxyError::BadRequest(
            "upstream provider uses a different API protocol".into(),
        ));
    }
    let url = endpoint.base_url.clone();
    let adapter: Arc<dyn Provider> = match protocol {
        "anthropic" => Arc::new(AnthropicProvider::new(url)),
        "gemini" => Arc::new(GeminiProvider::new(url)),
        _ => Arc::new(OpenAiProvider::new(url)),
    };
    Ok(ProxyUpstream {
        id: name.to_owned(),
        adapter,
        global,
    })
}

pub(super) async fn anthropic_messages(
    State(state): State<AppState>,
    Extension(project_access): Extension<ProjectAccess>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ProxyError> {
    let provider = resolve_provider_adapter(state.config.load_effective(), &headers, "anthropic")?;
    handle_tracked_post(
        state,
        project_access,
        headers,
        body,
        provider,
        "/v1/messages",
        None,
    )
    .await
}

pub(super) async fn openai_chat(
    State(state): State<AppState>,
    Extension(project_access): Extension<ProjectAccess>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ProxyError> {
    let provider = resolve_provider_adapter(state.config.load_effective(), &headers, "openai")?;
    handle_tracked_post(
        state,
        project_access,
        headers,
        body,
        provider,
        "/v1/chat/completions",
        None,
    )
    .await
}

pub(super) async fn openai_responses(
    State(state): State<AppState>,
    Extension(project_access): Extension<ProjectAccess>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ProxyError> {
    let mut provider = resolve_provider_adapter(state.config.load_effective(), &headers, "openai")?;
    provider.adapter =
        Arc::new(OpenAiProvider::new(provider.adapter.base_url().to_owned()).for_responses());
    handle_tracked_post(
        state,
        project_access,
        headers,
        body,
        provider,
        "/v1/responses",
        None,
    )
    .await
}

#[derive(Deserialize)]
pub(super) struct GeminiQuery {
    key: Option<String>,
}

pub(super) async fn gemini_generate(
    State(state): State<AppState>,
    Extension(project_access): Extension<ProjectAccess>,
    mut headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<GeminiQuery>,
    Path(model_action): Path<String>,
    body: Bytes,
) -> Result<Response, ProxyError> {
    let provider = resolve_provider_adapter(state.config.load_effective(), &headers, "gemini")?;
    let (model, is_stream) = if let Some(m) = model_action.strip_suffix(":streamGenerateContent") {
        (m.to_string(), true)
    } else if let Some(m) = model_action.strip_suffix(":generateContent") {
        (m.to_string(), false)
    } else {
        return Err(ProxyError::BadRequest(format!(
            "unsupported Gemini model action '{model_action}'"
        )));
    };
    if let Some(key) = query
        .key
        .filter(|_| !headers.contains_key("x-goog-api-key"))
    {
        let mut key = HeaderValue::from_str(&key)
            .map_err(|_| ProxyError::BadRequest("invalid Gemini API key header".into()))?;
        key.set_sensitive(true);
        headers.insert("x-goog-api-key", key);
    }
    let version = if uri.path().starts_with("/v1beta/") {
        "v1beta"
    } else {
        "v1"
    };
    handle_tracked_post(
        state,
        project_access,
        headers,
        body,
        provider,
        version,
        Some((model, is_stream)),
    )
    .await
}

pub async fn proxy_embeddings(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ProxyError> {
    let cfg = state.config.load_effective();
    let provider = resolve_provider_adapter(cfg, &headers, "openai")?;
    let url = provider.adapter.endpoint_for("/v1/embeddings");
    passthrough_request(
        &state.client,
        reqwest::Method::POST,
        &url,
        &headers,
        Some(body),
    )
    .await
}

pub async fn proxy_models_get(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ProxyError> {
    let cfg = state.config.load_effective();
    let is_anthropic =
        headers.contains_key("x-api-key") || headers.contains_key("anthropic-version");
    let protocol = if is_anthropic { "anthropic" } else { "openai" };
    let provider = resolve_provider_adapter(cfg, &headers, protocol)?;
    let url = provider.adapter.endpoint_for("/v1/models");
    passthrough_request(&state.client, reqwest::Method::GET, &url, &headers, None).await
}

fn header_truthy(headers: &HeaderMap, name: &str) -> bool {
    matches!(
        get_header_ci(headers, name)
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1") | Some("true") | Some("yes")
    )
}

async fn save_capture(directory: std::path::PathBuf, format: capture::Format, bytes: Bytes) {
    match tokio::task::spawn_blocking(move || capture::save(directory, format, &bytes)).await {
        Ok(Ok(())) => {}
        _ => tracing::warn!("could not write redacted provider capture"),
    }
}

async fn handle_tracked_post(
    state: AppState,
    project_access: ProjectAccess,
    headers: HeaderMap,
    body: Bytes,
    selected: ProxyUpstream,
    endpoint_path: &str,
    gemini_override: Option<(String, bool)>,
) -> Result<Response, ProxyError> {
    let provider = &selected.adapter;
    let now_nanos = now_unix_nanos();
    let now_ms = (now_nanos / 1_000_000) as i64;

    // Combined header fallback: X-Ember-Config: project=<path>;agent=<name>;session=<id>
    let combined = get_header_ci(&headers, X_EMBER_CONFIG)
        .map(parse_combined_config)
        .unwrap_or_default();

    // 1. Project & agent resolution (case-insensitive header → combined → env → default)
    let proj_hdr = get_header_ci(&headers, X_EMBER_PROJECT).or(combined.project.as_deref());
    let (proj_hash, proj_path) = match &project_access {
        ProjectAccess::Global => crate::session::key::default_project(),
        ProjectAccess::Local
            if proj_hdr.is_none() && std::env::var_os("EMBER_PROJECT").is_none() =>
        {
            crate::session::key::default_project()
        }
        access => {
            let path = match access {
                ProjectAccess::Local => proj_hdr.map(str::to_owned),
                ProjectAccess::Registered(path) => Some(path.to_string_lossy().into_owned()),
                ProjectAccess::Global => unreachable!(),
            };
            tokio::task::spawn_blocking(move || resolve_project(path.as_deref()))
                .await
                .map_err(|error| ProxyError::Internal(error.into()))?
        }
    };
    let agent_hdr = get_header_ci(&headers, X_EMBER_AGENT).or(combined.agent.as_deref());
    let agent = resolve_agent(agent_hdr);

    // 2. Parse body once (JSON Value)
    let parsed_body: Value =
        serde_json::from_slice(&body).unwrap_or_else(|_| Value::Object(serde_json::Map::new()));

    let (raw_model, force_stream) = if let Some((gm, gs)) = &gemini_override {
        (gm.clone(), Some(*gs))
    } else {
        let m = parsed_body
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        (m, None)
    };
    let req_had_prefix = raw_model.contains('/');
    let requested_model = normalize_model_name(&raw_model, &selected.id);
    let is_streaming = force_stream.unwrap_or_else(|| {
        parsed_body
            .get("stream")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    });

    // 3. Derive conversation_id & build SessionKey
    let sess_hdr = get_header_ci(&headers, X_EMBER_SESSION)
        .or(combined.session.as_deref())
        .or_else(|| get_header_ci(&headers, "x-session-id"));
    let conv_hdr = get_header_ci(&headers, X_EMBER_CONVERSATION_ID);
    let derived =
        derive::resolve_conversation(sess_hdr, conv_hdr, &proj_hash, &agent, &parsed_body);
    let key = SessionKey::new(&proj_hash, &agent, &derived.id);
    let session_id = key.to_storage_id();
    let derived_from_body = derived.fragile;

    tracing::debug!(
        agent = %agent,
        project_hash = %proj_hash,
        session = %derived.id,
        session_source = derived.source,
        model = %requested_model,
        "handling tracked request"
    );

    // 4. Load session from DashMap (or SQLite once on miss)
    let (session, existed) = state
        .cache
        .get_or_load(&key, &state.store, &state.write_behind)
        .await?;
    let generation = {
        let _guard = state.cache.lock_session(&session_id).await;
        state.keepalive.cancel(&session_id);
        session
            .request_generation
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1)
    };
    let pause_seconds = if existed && session.turn_count() > 0 {
        Some(session.pause_at(now_nanos).as_secs_f64())
    } else {
        None
    };

    // 5. Resolve 6-layer config (cached by project_dir, agent, model)
    let effective = match project_access {
        ProjectAccess::Global => Arc::clone(&selected.global),
        _ => {
            state
                .config
                .resolve_request_from(
                    Arc::clone(&selected.global),
                    &proj_path,
                    &agent,
                    &requested_model,
                )
                .await
        }
    };
    let cfg = Arc::clone(&effective.config);
    let ttl_registry = &effective.ttl;
    let req_started = Instant::now();

    // 5b. Observe pause & predict next pause (Phase E, lock-free).
    if let Some(pause_s) = pause_seconds {
        if cfg.prediction.enabled {
            state
                .predictor
                .observe(&session_id, &agent, pause_s, now_ms);
        }
    }
    let next_pause_prediction = if cfg.prediction.enabled && session.turn_count() >= 2 {
        state.predictor.predict(&session_id, &agent, now_ms)
    } else {
        None
    };

    // 5c. Subagent detection on first turn of a session (Phase F).
    let parent_hdr = get_header_ci(&headers, X_EMBER_PARENT_SESSION);
    let detected_subagent =
        if (!existed || session.turn_count() == 0) && cfg.routing.subagent.enabled {
            let det = state.subagents.detect_parent(
                parent_hdr,
                &proj_hash,
                &agent,
                &session_id,
                &parsed_body,
                now_ms,
            );
            state.subagents.record_activity(
                &proj_hash,
                &agent,
                &session_id,
                now_ms,
                det.as_ref().map_or(0, |d| d.depth),
                None,
            );
            det
        } else {
            state
                .subagents
                .record_activity(&proj_hash, &agent, &session_id, now_ms, 0, None);
            None
        };

    // 5d. Response cache check (Phase B — zero DB overhead when opt-in is off).
    let cacheability = response_cache::evaluate_cacheability(
        &cfg,
        &effective.response_cache_matcher,
        &headers,
        &agent,
        &parsed_body,
        &body,
    );
    let may_lookup_response_cache = cacheability == Cacheability::Allow
        || (cacheability != Cacheability::Bypass
            && (cfg.response_cache.enabled
                || cfg.agents.get(&agent).is_some_and(|a| a.response_cache)));
    let computed_prompt_hash = if may_lookup_response_cache {
        Some(response_cache::prompt_hash(&requested_model, &parsed_body))
    } else {
        None
    };
    if let Some(ref ph) = computed_prompt_hash {
        let store = state.store.clone();
        let proj_h = proj_hash.clone();
        let ph_c = ph.clone();
        if let Ok(Ok(Some(hit))) = tokio::task::spawn_blocking(move || {
            response_cache::lookup(&store, &proj_h, &ph_c, now_ms)
        })
        .await
        {
            let cache_hdr = if hit.streaming_collapsed {
                "hit-streaming-collapsed"
            } else {
                "hit"
            };
            tracing::info!(
                project_hash = %proj_hash,
                model = %hit.model,
                cache = cache_hdr,
                hit_count = hit.hit_count,
                "response_cache_hit"
            );
            let latency_ms = req_started.elapsed().as_millis() as i64;
            let project_write = StoreWrite::UpsertProject {
                hash: proj_hash.clone(),
                path: proj_path.clone(),
                name: cfg.project.name.clone(),
                ts_ms: now_ms,
            };
            let mut snapshot = session.snapshot();
            snapshot.last_turn_at = now_ms;
            snapshot.last_model = Some(hit.model.clone());
            snapshot.last_provider = Some(hit.provider.clone());
            snapshot.turn_count += 1;
            let _ = state
                .write_behind
                .push_batch(vec![
                    project_write,
                    StoreWrite::UpsertSession(snapshot),
                    StoreWrite::InsertTurn(TurnRecord {
                        session_id: session_id.clone(),
                        project_hash: proj_hash.clone(),
                        agent: agent.clone(),
                        ts: now_ms,
                        model_requested: requested_model.clone(),
                        model_used: hit.model.clone(),
                        provider: hit.provider.clone(),
                        pause_seconds,
                        input_tokens: 0,
                        cache_read_tokens: 0,
                        cache_create_tokens: 0,
                        output_tokens: 0,
                        cost_usd: 0.0,
                        cold_miss_usd: 0.0,
                        route_decision: "response_cache".to_string(),
                        cache_prediction: "response_cache".to_string(),
                        compacted: false,
                        derived_from_body,
                        accounting_status: AccountingStatus::Measured,
                        response_cache_hit: true,
                        latency_ms: Some(latency_ms),
                    }),
                ])
                .await;
            session.turn_count.fetch_add(1, Ordering::Relaxed);
            session.set_last_turn_at_nanos(now_nanos);

            let mut resp = Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .header(X_EMBER_RESPONSE_CACHE, cache_hdr);
            resp = apply_ember_headers(
                resp,
                &session_id,
                &proj_hash,
                "response_cache",
                "response_cache",
                &hit.model,
                false,
                Some((0.0, 0.0)),
            );
            resp = apply_prediction_header(resp, next_pause_prediction);
            return resp
                .body(Body::from(hit.response_blob))
                .map_err(|e| ProxyError::Internal(e.into()));
        }
    }

    // 6. Compute prefix hash for cross-agent warmth tracking (Phase C).
    let prefix_hash = if cfg.prefix_tracker.enabled {
        warmth::compute_prefix_hash(&parsed_body)
    } else {
        None
    };
    let warm_models = match prefix_hash.as_deref() {
        Some(pid) if cfg.prefix_tracker.enabled => {
            state
                .warmth
                .warm_models_for(&proj_hash, pid, &selected.id, now_ms)
        }
        _ => Vec::new(),
    };

    // 6b. Reframed warm-first cache-aware routing decision (with subagent override).
    let no_route = header_truthy(&headers, X_EMBER_NO_ROUTE);
    let decision = if no_route {
        RouteDecision::PassThrough {
            reason: "no_route_header",
        }
    } else if detected_subagent.is_some()
        && cfg
            .routing
            .subagent
            .model_override
            .as_deref()
            .is_some_and(|m| selected.supports_routing_to(m))
    {
        let target = cfg
            .routing
            .subagent
            .model_override
            .clone()
            .unwrap_or_else(|| requested_model.clone());
        RouteDecision::SwitchCold {
            from: requested_model.clone(),
            to: target,
            reason: "subagent_override",
        }
    } else if !selected.supports_routing_to(&requested_model) {
        RouteDecision::PassThrough {
            reason: "model_outside_upstream_namespace",
        }
    } else {
        let routed_session = session
            .last_provider()
            .filter(|previous| previous.as_ref() == selected.id)
            .and(existed.then_some(session.as_ref()));
        router::decide_warm_first(
            &cfg.routing,
            ttl_registry,
            routed_session,
            &requested_model,
            prefix_hash.as_deref(),
            &warm_models,
            now_nanos,
            |model| selected.supports_routing_to(model),
        )
    };

    let model_used = decision.model_to_use(&requested_model).to_string();
    let provider_used_name = selected.id.clone();
    let mut outbound_body: Bytes = body;
    let mut modified_json: Option<Value> = None;

    // 7. Rewrite model field if routing switched models
    if model_used != requested_model && gemini_override.is_none() {
        let mut json_body = parsed_body.clone();
        if let Some(obj) = json_body.as_object_mut() {
            let wire_model = if req_had_prefix {
                model_used.clone()
            } else {
                strip_provider_prefix(&model_used).to_string()
            };
            obj.insert("model".to_string(), Value::String(wire_model));
        }
        modified_json = Some(json_body);
    }

    let project_write = StoreWrite::UpsertProject {
        hash: proj_hash.clone(),
        path: proj_path.clone(),
        name: cfg.project.name.clone(),
        ts_ms: now_ms,
    };
    // Only estimate context size when compaction could apply.
    let no_compact = header_truthy(&headers, X_EMBER_NO_COMPACT);
    let mut compacted = false;
    let mut compaction_cost_usd = 0.0;
    let turn_count = session.turn_count();
    if !no_compact
        && cfg.compaction.enabled
        && turn_count >= 3
        && compaction::should_compact(
            &cfg.compaction,
            turn_count,
            compaction::estimate_request_tokens(&parsed_body),
        )
    {
        let target = modified_json.as_ref().unwrap_or(&parsed_body);
        if let Some(outcome) = compaction::compact_request(
            &state.client,
            &cfg,
            &selected.global.config,
            target,
            (&selected.id, provider.base_url(), provider.name()),
            &headers,
        )
        .await
        {
            if let Some(body) = outcome.new_body {
                compacted = true;
                outbound_body = Bytes::from(body);
                modified_json = None;
            }
            compaction_cost_usd = outcome.cost_usd;
            record_compaction(
                &state,
                &session,
                project_write.clone(),
                CompactionRecord {
                    session_id: session_id.clone(),
                    ts: now_ms,
                    tokens_before: outcome.tokens_before as i64,
                    tokens_after: outcome.tokens_after as i64,
                    cost_usd: outcome.cost_usd,
                },
            )
            .await?;
        }
    }

    if let Some(json) = modified_json {
        if let Ok(bytes) = serde_json::to_vec(&json) {
            outbound_body = Bytes::from(bytes);
        }
    }

    // 8b. Explicit Gemini cachedContents lifecycle (Phase A.3)
    if let Some((_gm, _gs)) = &gemini_override {
        let ep_cfg = cfg.providers.get(&selected.id);
        if ep_cfg.is_some_and(|ep| ep.is_explicit_caching()) {
            let explicit_ttl_secs = ep_cfg
                .and_then(|ep| ep.explicit_ttl_duration().ok())
                .map(|d| d.as_secs().clamp(1, 3600))
                .unwrap_or(600);
            let explicit_ttl_nanos = explicit_ttl_secs.saturating_mul(1_000_000_000);
            let source_body: Value =
                serde_json::from_slice(&outbound_body).unwrap_or_else(|_| parsed_body.clone());
            if let Some(existing) = state.gemini_cache.get_valid(&session_id, now_nanos) {
                state.gemini_cache.touch(&session_id, now_nanos);
                let rewritten = gemini::rewrite_with_cached_content(
                    &source_body,
                    &existing.name,
                    existing.prefix_len,
                );
                if let Ok(bytes) = serde_json::to_vec(&rewritten) {
                    outbound_body = Bytes::from(bytes);
                }
            } else if let Some((payload, prefix_len)) =
                gemini::build_cached_content_payload(&model_used, &source_body, explicit_ttl_secs)
            {
                let create_url =
                    format!("{}/{}/cachedContents", provider.base_url(), endpoint_path);
                let mut create_req = state
                    .client
                    .post(&create_url)
                    .timeout(Duration::from_secs(15))
                    .json(&payload);
                create_req = copy_passthrough_headers(create_req, &headers);
                if let Ok(resp) = create_req.send().await {
                    if resp.status().is_success() {
                        if let Ok(created_json) = resp.json::<Value>().await {
                            if let Some(cache_name) =
                                created_json.get("name").and_then(Value::as_str)
                            {
                                let cached_tokens = created_json
                                    .get("usageMetadata")
                                    .and_then(|m| m.get("totalTokenCount"))
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0);
                                let prefix_hash = {
                                    use sha2::{Digest, Sha256};
                                    let bytes = serde_json::to_vec(&payload.get("contents"))
                                        .unwrap_or_default();
                                    hex::encode(Sha256::digest(bytes))
                                };
                                let api_key_header = headers
                                    .get("x-goog-api-key")
                                    .and_then(|v| v.to_str().ok())
                                    .map(|v| ("x-goog-api-key".to_string(), v.to_string()))
                                    .or_else(|| {
                                        headers
                                            .get("authorization")
                                            .and_then(|v| v.to_str().ok())
                                            .map(|v| ("authorization".to_string(), v.to_string()))
                                    });
                                state.gemini_cache.insert(
                                    session_id.clone(),
                                    GeminiExplicitCacheEntry {
                                        name: cache_name.to_string(),
                                        model: model_used.clone(),
                                        provider: selected.id.clone(),
                                        base_url: provider.base_url().to_string(),
                                        api_version: endpoint_path.to_string(),
                                        prefix_hash: prefix_hash.clone(),
                                        prefix_len,
                                        cached_tokens,
                                        created_at_nanos: now_nanos,
                                        expires_at_nanos: now_nanos
                                            .saturating_add(explicit_ttl_nanos),
                                        last_used_nanos: now_nanos,
                                        ttl_seconds: explicit_ttl_secs,
                                        api_key_header,
                                    },
                                );
                                let warm_until_ms = now_ms.saturating_add(
                                    (explicit_ttl_secs as i64).saturating_mul(1000),
                                );
                                let entry = state.warmth.record_in_memory(
                                    &proj_hash,
                                    &prefix_hash,
                                    &selected.id,
                                    &model_used,
                                    cached_tokens,
                                    warm_until_ms,
                                    now_ms,
                                    "explicit_create",
                                );
                                let store = state.store.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    warmth::persist_warmth(&store, &entry)
                                })
                                .await;
                                let rewritten = gemini::rewrite_with_cached_content(
                                    &source_body,
                                    cache_name,
                                    prefix_len,
                                );
                                if let Ok(bytes) = serde_json::to_vec(&rewritten) {
                                    outbound_body = Bytes::from(bytes);
                                }
                            }
                        }
                    } else {
                        tracing::debug!(
                            status = %resp.status(),
                            "Gemini explicit cachedContents creation failed; falling back to inline request"
                        );
                    }
                }
            }
        }
    }

    // 9. Determine upstream URL
    let url = if gemini_override.is_some() {
        let bare = strip_provider_prefix(&model_used);
        let action = if is_streaming {
            "streamGenerateContent"
        } else {
            "generateContent"
        };
        let mut url = reqwest::Url::parse(provider.base_url())
            .map_err(|error| ProxyError::Internal(error.into()))?;
        url.path_segments_mut()
            .map_err(|_| ProxyError::BadRequest("invalid Gemini upstream URL".into()))?
            .pop_if_empty()
            .extend([endpoint_path, "models", &format!("{bare}:{action}")]);
        if is_streaming {
            url.query_pairs_mut().append_pair("alt", "sse");
        }
        url.into()
    } else {
        provider.endpoint_for(endpoint_path)
    };

    let keepalive_request = if provider.name() == "anthropic"
        && cfg.keepalive.enabled
        && cfg
            .keepalive
            .providers
            .iter()
            .any(|name| name == "anthropic" || name == &selected.id)
        && !header_truthy(&headers, X_EMBER_NO_KEEPALIVE)
        && PausePredictor::should_keepalive(
            next_pause_prediction,
            ttl_registry.for_model(&model_used).as_secs_f64(),
            cfg.prediction.min_confidence,
        ) {
        crate::keepalive::replay_body(&outbound_body).map(|payload| {
            let mut request =
                copy_passthrough_headers(state.client.post(&url).json(&payload), &headers);
            if !headers.contains_key("anthropic-version") {
                request = request.header("anthropic-version", "2023-06-01");
            }
            request
        })
    } else {
        None
    };
    // 10. Forward request verbatim headers (never log secrets).
    // If client omitted auth and provider has api_key_env configured, resolve from env at request time.
    let mut req = state.client.post(&url);
    req = copy_passthrough_headers(req, &headers);
    if let Some(ep) = cfg.providers.get(&selected.id) {
        let has_auth = headers.contains_key("authorization")
            || headers.contains_key("x-api-key")
            || headers.contains_key("x-goog-api-key");
        if !has_auth
            && ep
                .api_key_env
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
        {
            match ep.resolve_api_key() {
                Ok(Some(secret)) => {
                    req = match provider.name() {
                        "anthropic" => req.header("x-api-key", secret),
                        "gemini" => req.header("x-goog-api-key", secret),
                        _ => req.bearer_auth(secret),
                    };
                }
                Ok(None) => {}
                Err(err) => {
                    return Err(ProxyError::BadRequest(err.to_string()));
                }
            }
        }
        for (hk, hv) in &ep.headers {
            if !headers.contains_key(hk.as_str()) {
                req = req.header(hk.as_str(), hv.as_str());
            }
        }
    }
    let upstream = req.body(outbound_body).send().await?;
    let status = upstream.status();
    let upstream_headers = upstream.headers().clone();
    let content_type = upstream_headers.get("content-type").cloned();
    let upstream_is_sse = content_type
        .as_ref()
        .and_then(|v| v.to_str().ok())
        .map(|s| s.contains("text/event-stream"))
        .unwrap_or(false);

    if !status.is_success() {
        let response =
            copy_rate_limit_headers(&upstream_headers, Response::builder().status(status));
        let mut response = apply_ember_headers(
            response,
            &session_id,
            &proj_hash,
            decision.prediction_str(),
            decision.as_decision_str(),
            &model_used,
            compacted,
            None,
        );
        if let Some(content_type) = content_type {
            response = response.header("content-type", content_type);
        }
        return response
            .body(Body::from_stream(upstream.bytes_stream()))
            .map_err(|error| ProxyError::Internal(error.into()));
    }

    let ttl_nanos = ttl_registry
        .for_model(&model_used)
        .as_nanos()
        .min(u128::from(u64::MAX)) as u64;

    let upstream_is_json = content_type
        .as_ref()
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json") || value.contains("+json"));
    let should_store_cache = cacheability == Cacheability::Allow;
    let resp_cache_hdr = if should_store_cache {
        "stored"
    } else if cacheability == Cacheability::Bypass {
        "bypass"
    } else {
        "miss"
    };
    let response_cache_ttl_ms = effective.response_cache_matcher.ttl_ms;
    let response_cache_key = if should_store_cache {
        computed_prompt_hash
            .or_else(|| Some(response_cache::prompt_hash(&requested_model, &parsed_body)))
    } else {
        None
    };

    if upstream_is_sse || (is_streaming && !upstream_is_json) {
        let capture_directory = capture::destination();
        let decision_str = decision.as_decision_str();
        let prediction = decision.prediction_str();
        let response = copy_rate_limit_headers(
            &upstream_headers,
            Response::builder().status(status).header(
                "content-type",
                content_type
                    .filter(|_| upstream_is_sse)
                    .unwrap_or_else(|| HeaderValue::from_static("text/event-stream")),
            ),
        );
        let response = apply_ember_headers(
            response,
            &session_id,
            &proj_hash,
            prediction,
            decision_str,
            &model_used,
            compacted,
            None,
        )
        .header(X_EMBER_RESPONSE_CACHE, resp_cache_hdr);
        let response = apply_prediction_header(response, next_pause_prediction);
        let provider_name_for_cache = provider.name();
        let provider = Arc::clone(provider);
        let subagent_link = detected_subagent;
        let stream_prefix = prefix_hash;
        let stream = sse::relay_with_text(
            upstream.bytes_stream(),
            provider,
            capture_directory.is_some(),
            should_store_cache,
            move |usage, captured, assembled_text| async move {
                if let (Some(directory), Some(bytes)) = (capture_directory, captured) {
                    save_capture(directory, capture::Format::Sse, Bytes::from(bytes)).await;
                }
                if let Some(text) = assembled_text.as_deref() {
                    state.subagents.record_activity(
                        &proj_hash,
                        &agent,
                        &session_id,
                        now_unix_ms(),
                        subagent_link.as_ref().map_or(0, |d| d.depth),
                        Some(text),
                    );
                    if let Some(ph) = response_cache_key {
                        let blob = response_cache::build_collapsed_response(
                            provider_name_for_cache,
                            &model_used,
                            text,
                            usage.unwrap_or_default(),
                        );
                        let store = state.store.clone();
                        let proj_h = proj_hash.clone();
                        let prov_n = provider_used_name.clone();
                        let mod_u = model_used.clone();
                        let max_entries = cfg.response_cache.max_entries;
                        let max_bytes = cfg.response_cache.max_size_mb.saturating_mul(1024 * 1024);
                        let _ = tokio::task::spawn_blocking(move || {
                            response_cache::put(
                                &store,
                                &proj_h,
                                &ph,
                                &prov_n,
                                &mod_u,
                                &blob,
                                true,
                                now_unix_ms(),
                                response_cache_ttl_ms,
                                max_entries,
                                max_bytes,
                            )
                        })
                        .await;
                    }
                }
                let latency_ms = req_started.elapsed().as_millis() as i64;
                finalize_turn(
                    &state,
                    &session,
                    &cfg,
                    project_write,
                    &proj_hash,
                    &agent,
                    &session_id,
                    &requested_model,
                    &model_used,
                    &provider_used_name,
                    pause_seconds,
                    usage,
                    decision_str,
                    prediction,
                    compacted,
                    derived_from_body,
                    now_nanos,
                    ttl_nanos,
                    generation,
                    keepalive_request,
                    stream_prefix,
                    subagent_link,
                    Some(latency_ms),
                )
                .await
                .map_err(std::io::Error::other)?;
                Ok(())
            },
        );
        response
            .body(Body::from_stream(stream))
            .map_err(|error| ProxyError::Internal(error.into()))
    } else {
        let resp_bytes = upstream.bytes().await?;
        let latency_ms = req_started.elapsed().as_millis() as i64;
        if let Some(directory) = capture::destination() {
            save_capture(directory, capture::Format::Json, resp_bytes.clone()).await;
        }
        let resp_json = serde_json::from_slice::<Value>(&resp_bytes).ok();
        let parsed_usage = resp_json.as_ref().and_then(|j| provider.parse_usage(j));

        // Capture in-memory response snippet for subagent temporal+content detection.
        if let Some(j) = resp_json.as_ref() {
            if let Some(snippet) = extract_response_text_snippet(j) {
                state.subagents.record_activity(
                    &proj_hash,
                    &agent,
                    &session_id,
                    now_unix_ms(),
                    detected_subagent.as_ref().map_or(0, |d| d.depth),
                    Some(&snippet),
                );
            }
        }

        // Store non-streaming 200 JSON response if cacheable.
        if let (Some(ph), true) = (response_cache_key, resp_json.is_some()) {
            let store = state.store.clone();
            let proj_h = proj_hash.clone();
            let prov_n = provider_used_name.clone();
            let mod_u = model_used.clone();
            let blob = resp_bytes.to_vec();
            let max_entries = cfg.response_cache.max_entries;
            let max_bytes = cfg.response_cache.max_size_mb.saturating_mul(1024 * 1024);
            let _ = tokio::task::spawn_blocking(move || {
                response_cache::put(
                    &store,
                    &proj_h,
                    &ph,
                    &prov_n,
                    &mod_u,
                    &blob,
                    false,
                    now_unix_ms(),
                    response_cache_ttl_ms,
                    max_entries,
                    max_bytes,
                )
            })
            .await;
        }

        let turn_cost = finalize_turn(
            &state,
            &session,
            &cfg,
            project_write,
            &proj_hash,
            &agent,
            &session_id,
            &requested_model,
            &model_used,
            &provider_used_name,
            pause_seconds,
            parsed_usage,
            decision.as_decision_str(),
            decision.prediction_str(),
            compacted,
            derived_from_body,
            now_nanos,
            ttl_nanos,
            generation,
            keepalive_request,
            prefix_hash,
            detected_subagent,
            Some(latency_ms),
        )
        .await?;

        let mut resp = Response::builder().status(status);
        if let Some(ct) = content_type {
            resp = resp.header("content-type", ct);
        }
        resp = copy_rate_limit_headers(&upstream_headers, resp);
        resp = apply_ember_headers(
            resp,
            &session_id,
            &proj_hash,
            decision.prediction_str(),
            decision.as_decision_str(),
            &model_used,
            compacted,
            turn_cost.map(|cost| (cost.total_usd + compaction_cost_usd, cost.cold_miss_usd)),
        )
        .header(X_EMBER_RESPONSE_CACHE, resp_cache_hdr);
        resp = apply_prediction_header(resp, next_pause_prediction);
        resp.body(Body::from(resp_bytes))
            .map_err(|e| ProxyError::Internal(e.into()))
    }
}

async fn record_compaction(
    state: &AppState,
    session: &Arc<crate::session::state::CachedSession>,
    project: StoreWrite,
    compaction: CompactionRecord,
) -> anyhow::Result<()> {
    let _guard = state.cache.lock_session(&compaction.session_id).await;
    if !is_current_session(state, session) {
        return Ok(());
    }
    let mut snapshot = session.snapshot();
    snapshot.total_cost_usd += compaction.cost_usd;
    let cost = compaction.cost_usd;
    state
        .write_behind
        .push_batch(vec![
            project,
            StoreWrite::UpsertSession(snapshot),
            StoreWrite::InsertCompaction(compaction),
        ])
        .await?;
    session.add_cost(cost, 0.0);
    Ok(())
}

fn is_current_session(
    state: &AppState,
    session: &Arc<crate::session::state::CachedSession>,
) -> bool {
    state
        .cache
        .get(&session.key)
        .is_some_and(|current| Arc::ptr_eq(&current, session))
}

#[allow(clippy::too_many_arguments)]
async fn finalize_turn(
    state: &AppState,
    session: &Arc<crate::session::state::CachedSession>,
    cfg: &Arc<crate::config::Config>,
    project_write: StoreWrite,
    proj_hash: &str,
    agent: &str,
    session_id: &str,
    model_requested: &str,
    model_used: &str,
    provider_name: &str,
    pause_seconds: Option<f64>,
    usage: Option<Usage>,
    route_decision: &str,
    cache_prediction: &str,
    compacted: bool,
    derived_from_body: bool,
    started_at_nanos: u64,
    ttl_nanos: u64,
    generation: u64,
    keepalive_request: Option<reqwest::RequestBuilder>,
    prefix_hash: Option<String>,
    subagent_link: Option<crate::subagent::ParentDetection>,
    latency_ms: Option<i64>,
) -> anyhow::Result<Option<cost::TurnCost>> {
    let pricing = cost::lookup_pricing(&cfg.pricing, model_used);
    let accounting_status = match (&usage, &pricing) {
        (None, _) => AccountingStatus::MissingUsage,
        (_, None) => AccountingStatus::MissingPricing,
        _ => AccountingStatus::Measured,
    };
    let cost = usage
        .zip(pricing.as_ref())
        .map(|(usage, pricing)| cost::compute(usage, pricing));
    let turn_cost = cost.unwrap_or_default();
    let usage = usage.unwrap_or_default();
    let ctx_tokens = usage.total_context_tokens();

    let _guard = state.cache.lock_session(session_id).await;
    if !is_current_session(state, session) {
        return Ok(cost);
    }
    let now_nanos = now_unix_nanos().max(session.last_turn_at_nanos().saturating_add(1));
    let warm_remaining = started_at_nanos
        .saturating_add(ttl_nanos)
        .saturating_sub(now_nanos);
    let ts_ms = (now_nanos / 1_000_000) as i64;
    let mut snapshot = session.snapshot();
    snapshot.last_turn_at = ts_ms;
    snapshot.last_model = Some(model_used.to_owned());
    snapshot.last_provider = Some(provider_name.to_owned());
    snapshot.context_tokens = ctx_tokens as i64;
    snapshot.turn_count += 1;
    snapshot.total_cost_usd += turn_cost.total_usd;
    snapshot.cold_miss_usd += turn_cost.cold_miss_usd;
    snapshot.warm_model = Some(model_used.to_owned());
    snapshot.warm_until_unix =
        Some((now_nanos.saturating_add(warm_remaining) / 1_000_000_000) as i64);
    // Build prefix warmth update before pushing the single batched transaction.
    let warmth_write = if cfg.prefix_tracker.enabled {
        prefix_hash.map(|pid| {
            let warm_until_ms = ts_ms.saturating_add((warm_remaining / 1_000_000) as i64);
            let entry = state.warmth.record_in_memory(
                proj_hash,
                &pid,
                provider_name,
                model_used,
                ctx_tokens,
                warm_until_ms,
                ts_ms,
                "request",
            );
            StoreWrite::UpsertPrefixWarmth(entry)
        })
    } else {
        None
    };

    let mut writes = vec![
        project_write,
        StoreWrite::UpsertSession(snapshot),
        StoreWrite::InsertTurn(TurnRecord {
            session_id: session_id.to_string(),
            project_hash: proj_hash.to_string(),
            agent: agent.to_string(),
            ts: ts_ms,
            model_requested: model_requested.to_string(),
            model_used: model_used.to_string(),
            provider: provider_name.to_string(),
            pause_seconds,
            input_tokens: usage.input_tokens as i64,
            cache_read_tokens: usage.cache_read_tokens as i64,
            cache_create_tokens: usage.cache_create_tokens as i64,
            output_tokens: usage.output_tokens as i64,
            cost_usd: turn_cost.total_usd,
            cold_miss_usd: turn_cost.cold_miss_usd,
            route_decision: route_decision.to_string(),
            cache_prediction: cache_prediction.to_string(),
            compacted,
            derived_from_body,
            accounting_status,
            response_cache_hit: false,
            latency_ms,
        }),
    ];
    if let Some(w) = warmth_write {
        writes.push(w);
    }
    state.write_behind.push_batch(writes).await?;
    session.record_turn(
        now_nanos,
        model_used,
        provider_name,
        ctx_tokens,
        turn_cost.total_usd,
        turn_cost.cold_miss_usd,
        warm_remaining,
        compacted,
    );
    *session.last_accounting.write() = accounting_status;
    session.dirty.store(false, Ordering::Relaxed);

    // Persist detected subagent link (Phase F).
    if let Some(link) = subagent_link {
        let store = state.store.clone();
        let sid = session_id.to_string();
        let _ = tokio::task::spawn_blocking(move || {
            let _ =
                crate::subagent::link_subagent(&store, &sid, &link.parent_session_id, link.depth);
        })
        .await;
    }

    // Mark any pending prewarm event as useful (cache hit) or wasted (Phase H).
    if cfg.prewarm.enabled {
        let store = state.store.clone();
        let sid = session_id.to_string();
        let hit = usage.cache_read_tokens > 0;
        tokio::task::spawn_blocking(move || {
            let _ = prewarm::mark_last_prewarm_outcome(&store, &sid, hit);
        });
    }

    if session.request_generation.load(Ordering::Relaxed) == generation {
        if let Some(request) = keepalive_request {
            state.keepalive.schedule(
                Arc::clone(session),
                generation,
                model_used.to_string(),
                ctx_tokens,
                request,
                Arc::clone(cfg),
                ttl_nanos,
                state.cache.clone(),
                state.write_behind.clone(),
            );
        }
    }

    Ok(cost)
}

#[allow(clippy::too_many_arguments)]
fn apply_ember_headers(
    mut resp: axum::http::response::Builder,
    session_id: &str,
    proj_hash: &str,
    prediction: &str,
    route_decision: &str,
    model: &str,
    compacted: bool,
    costs: Option<(f64, f64)>,
) -> axum::http::response::Builder {
    if let Ok(v) = HeaderValue::from_str(session_id) {
        resp = resp.header(X_EMBER_SESSION, v);
    }
    if let Ok(v) = HeaderValue::from_str(proj_hash) {
        resp = resp.header(X_EMBER_PROJECT_HASH, v);
    }
    if let Ok(v) = HeaderValue::from_str(prediction) {
        resp = resp.header(X_EMBER_PREDICTION, v);
    }
    if let Ok(v) = HeaderValue::from_str(route_decision) {
        resp = resp.header(X_EMBER_ROUTE_DECISION, v);
    }
    if let Ok(v) = HeaderValue::from_str(model) {
        resp = resp.header(X_EMBER_MODEL, v);
    }
    resp = resp.header(X_EMBER_COMPACTED, if compacted { "true" } else { "false" });
    if let Some((total, cold_miss)) = costs {
        if let Ok(v) = HeaderValue::from_str(&format!("{total:.6}")) {
            resp = resp.header(X_EMBER_COST_USD, v);
        }
        if let Ok(v) = HeaderValue::from_str(&format!("{cold_miss:.6}")) {
            resp = resp.header(X_EMBER_COLD_MISS_USD, v);
        }
    }
    resp
}

fn apply_prediction_header(
    mut resp: axum::http::response::Builder,
    prediction: Option<crate::prediction::PausePrediction>,
) -> axum::http::response::Builder {
    if let Some(pred) = prediction {
        if let Ok(v) = HeaderValue::from_str(&pred.to_header_value()) {
            resp = resp.header(X_EMBER_NEXT_PAUSE_PREDICTION, v);
        }
    }
    resp
}

fn extract_response_text_snippet(v: &Value) -> Option<String> {
    if let Some(arr) = v.get("content").and_then(Value::as_array) {
        let joined: String = arr
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" ");
        if !joined.is_empty() {
            return Some(joined);
        }
    }
    if let Some(text) = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
    {
        return Some(text.to_string());
    }
    if let Some(text) = v
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("content"))
        .and_then(|c| c.get("parts"))
        .and_then(Value::as_array)
        .and_then(|p| p.first())
        .and_then(|p| p.get("text"))
        .and_then(Value::as_str)
    {
        return Some(text.to_string());
    }
    None
}

fn copy_passthrough_headers(
    mut req: reqwest::RequestBuilder,
    headers: &HeaderMap,
) -> reqwest::RequestBuilder {
    for (name, val) in headers.iter() {
        let lower = name.as_str();
        if lower == "authorization"
            || lower == "content-type"
            || lower == "accept"
            || lower == "accept-language"
            || lower == "user-agent"
            || lower == "x-api-key"
            || lower == "x-goog-api-key"
            || lower == "http-referer"
            || lower == "x-title"
            || lower == "x-session-id"
            || lower.starts_with("anthropic-")
            || lower.starts_with("openai-")
            || lower.starts_with("x-stainless-")
        {
            req = req.header(name, val);
        }
    }
    req
}

async fn passthrough_request(
    client: &reqwest::Client,
    method: reqwest::Method,
    url: &str,
    headers: &HeaderMap,
    body: Option<Bytes>,
) -> Result<Response, ProxyError> {
    let mut req = client.request(method, url);
    req = copy_passthrough_headers(req, headers);
    if let Some(b) = body {
        req = req.body(b);
    }
    let upstream = req.send().await?;
    let status = upstream.status();
    let upstream_headers = upstream.headers().clone();
    let content_type = upstream_headers.get("content-type").cloned();
    let stream = upstream.bytes_stream();
    let mut resp = Response::builder().status(status);
    if let Some(ct) = content_type {
        resp = resp.header("content-type", ct);
    }
    resp = copy_rate_limit_headers(&upstream_headers, resp);
    resp.body(Body::from_stream(stream))
        .map_err(|e| ProxyError::Internal(e.into()))
}
