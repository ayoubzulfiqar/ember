pub mod advise;
pub mod agents;
pub mod anomalies;
pub mod cache;
pub mod capture;
pub mod config;
pub mod costs;
pub mod doctor;
pub mod init;
pub mod keepalive;
pub mod predict;
pub mod pricing;
pub mod providers;
pub mod savings;
pub mod serve;
pub mod sessions;
pub mod status;
pub mod ttl;
pub mod uninstall;
pub mod validation;
pub mod wrap;

pub(super) fn admin_request(
    request: reqwest::RequestBuilder,
    config: &crate::config::ServerConfig,
) -> reqwest::RequestBuilder {
    match config.resolved_admin_token() {
        Some(token) => request.bearer_auth(token),
        None => request,
    }
}
