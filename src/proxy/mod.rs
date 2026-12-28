mod access;
pub mod errors;
pub mod handlers;
pub mod headers;
pub mod sse;

use axum::Router;
use axum::{
    middleware,
    routing::{get, post},
};
use handlers::AppState;

pub fn build(state: AppState) -> Router {
    build_with_proxy_auth(state, false)
}

pub fn build_with_proxy_auth(state: AppState, require_proxy_token: bool) -> Router {
    let proxy = Router::new()
        .route("/v1/messages", post(handlers::anthropic_messages))
        .route("/v1/chat/completions", post(handlers::openai_chat))
        .route("/v1/models", get(handlers::proxy_models_get))
        .route("/v1/embeddings", post(handlers::proxy_embeddings))
        .route("/v1/responses", post(handlers::openai_responses))
        .route(
            "/v1beta/models/:model_action",
            post(handlers::gemini_generate),
        )
        .route("/v1/models/:model_action", post(handlers::gemini_generate))
        .route_layer(middleware::from_fn_with_state(
            (state.clone(), require_proxy_token),
            access::authorize,
        ));

    Router::new()
        .route("/healthz", get(handlers::healthz))
        .merge(proxy)
        // Management endpoints
        .route("/_ember/health", get(handlers::mgmt_health))
        .route("/_ember/status", get(handlers::mgmt_status))
        .route("/_ember/version", get(handlers::mgmt_version))
        .route("/_ember/projects", get(handlers::mgmt_projects_list))
        .route("/_ember/projects/:hash", get(handlers::mgmt_project_get))
        .route(
            "/_ember/projects/:hash/sessions",
            get(handlers::mgmt_sessions_list),
        )
        .route(
            "/_ember/projects/:hash/sessions/:id",
            get(handlers::mgmt_session_get).delete(handlers::mgmt_session_delete),
        )
        .route(
            "/_ember/projects/:hash/sessions/:id/cost",
            get(handlers::mgmt_session_cost),
        )
        .route(
            "/_ember/sessions/:id/last-turn",
            get(handlers::mgmt_session_last_turn),
        )
        .route(
            "/_ember/projects/:hash/costs/attribution",
            get(handlers::mgmt_attribution),
        )
        .route(
            "/_ember/projects/:hash/response-cache/stats",
            get(handlers::mgmt_response_cache_stats),
        )
        .route(
            "/_ember/projects/:hash/response-cache/entries",
            get(handlers::mgmt_response_cache_entries),
        )
        .route(
            "/_ember/projects/:hash/response-cache",
            axum::routing::delete(handlers::mgmt_response_cache_clear),
        )
        .route(
            "/_ember/projects/:hash/response-cache/:id",
            axum::routing::delete(handlers::mgmt_response_cache_delete),
        )
        .route(
            "/_ember/projects/:hash/response-cache/:id/replay",
            post(handlers::mgmt_response_cache_replay),
        )
        .route(
            "/_ember/projects/:hash/prefix-warmth",
            get(handlers::mgmt_prefix_warmth_list),
        )
        .route(
            "/_ember/projects/:hash/prefix-warmth/summary",
            get(handlers::mgmt_prefix_warmth_summary),
        )
        .route(
            "/_ember/projects/:hash/prefix-warmth/:prefix_id",
            get(handlers::mgmt_prefix_warmth_detail),
        )
        .route("/_ember/agents", get(handlers::mgmt_agents_list))
        .route("/_ember/ttl", get(handlers::mgmt_ttl_list))
        .route("/_ember/keepalive", get(handlers::mgmt_keepalive_list))
        .route("/_ember/config", get(handlers::mgmt_config_get))
        .with_state(state)
}
