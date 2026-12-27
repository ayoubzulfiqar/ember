use super::errors::ProxyError;
use super::handlers::AppState;
use super::headers::{get_header_ci, parse_combined_config, X_EMBER_CONFIG, X_EMBER_PROJECT};
use crate::config::ServerConfig;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::HeaderMap;
use axum::middleware::Next;
use axum::response::Response;
use std::net::SocketAddr;
use std::path::PathBuf;
use subtle::ConstantTimeEq;

const PROXY_TOKEN_HEADER: &str = "x-ember-proxy-token";

#[derive(Clone)]
pub(super) enum ProjectAccess {
    Local,
    Registered(PathBuf),
    Global,
}

pub(super) fn token_matches(expected: &str, supplied: &str) -> bool {
    bool::from(expected.as_bytes().ct_eq(supplied.as_bytes()))
}

pub(super) async fn authorize(
    State((state, require_proxy_token)): State<(AppState, bool)>,
    mut request: Request,
    next: Next,
) -> Result<Response, ProxyError> {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|peer| peer.0);
    let config = state.config.load();
    let access = project_access(&config.server, request.headers(), peer, require_proxy_token)?;
    request.headers_mut().remove(PROXY_TOKEN_HEADER);
    request.extensions_mut().insert(access);
    Ok(next.run(request).await)
}

fn project_access(
    config: &ServerConfig,
    headers: &HeaderMap,
    peer: Option<SocketAddr>,
    require_proxy_token: bool,
) -> Result<ProjectAccess, ProxyError> {
    match config.resolved_proxy_token() {
        Some(expected) => {
            let supplied = get_header_ci(headers, PROXY_TOKEN_HEADER).unwrap_or_default();
            if !token_matches(&expected, supplied) {
                return Err(ProxyError::Unauthorized);
            }
        }
        None if !require_proxy_token
            && config.proxy_token.is_none()
            && peer.is_some_and(|addr| addr.ip().is_loopback()) =>
        {
            return Ok(ProjectAccess::Local);
        }
        None => return Err(ProxyError::Unauthorized),
    }

    let combined = get_header_ci(headers, X_EMBER_CONFIG).map(parse_combined_config);
    let project = get_header_ci(headers, X_EMBER_PROJECT)
        .or_else(|| {
            combined
                .as_ref()
                .and_then(|config| config.project.as_deref())
        })
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let Some(project) = project else {
        return Ok(ProjectAccess::Global);
    };
    config
        .projects
        .get(project)
        .cloned()
        .map(ProjectAccess::Registered)
        .ok_or_else(|| ProxyError::BadRequest("unknown project alias".into()))
}
