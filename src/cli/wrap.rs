use crate::agents::specs::KNOWN_AGENTS;
use crate::config::Config;
use crate::proxy::headers::{
    parse_combined_config, X_EMBER_AGENT, X_EMBER_CONFIG, X_EMBER_PROJECT, X_EMBER_SESSION,
};
use crate::util::canonicalize_project_path;
use anyhow::{bail, Context, Result};
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

#[derive(Clone)]
struct Relay {
    client: reqwest::Client,
    target: String,
    capability: String,
    project: Option<HeaderValue>,
    agent: HeaderValue,
    session: HeaderValue,
    token: Option<HeaderValue>,
}

pub async fn run(command: &[String]) -> Result<()> {
    let Some((program, args)) = command.split_first() else {
        bail!("usage: ember wrap <command> [args...]");
    };
    let config = Config::load(None)?;
    let project = canonicalize_project_path(&std::env::current_dir()?);
    let binary = Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(program);
    let bare_binary = binary.strip_suffix(".exe").unwrap_or(binary);
    let agent = KNOWN_AGENTS
        .iter()
        .find(|spec| spec.binaries.contains(&bare_binary))
        .map_or(bare_binary, |spec| spec.name);
    let mut random = [0u8; 24];
    getrandom::fill(&mut random)
        .map_err(|error| anyhow::anyhow!("generating wrap identity: {error}"))?;
    let capability = format!("/{}", hex::encode(&random[..16]));
    let session = hex::encode(&random[16..]);
    let configured_project = if config.server.resolved_proxy_token().is_some() {
        config
            .server
            .projects
            .iter()
            .find_map(|(alias, path)| {
                (canonicalize_project_path(path) == project).then_some(alias.as_str())
            })
            .map(HeaderValue::from_str)
            .transpose()?
    } else {
        Some(HeaderValue::from_bytes(
            project.to_string_lossy().as_bytes(),
        )?)
    };
    let bind = std::env::var("EMBER_WRAP_BIND").unwrap_or(config.server.bind.clone());
    let relay = Relay {
        client: reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(100))
            .build()?,
        target: daemon_origin(&bind)?,
        capability: capability.clone(),
        project: configured_project,
        agent: HeaderValue::from_str(agent)?,
        session: HeaderValue::from_str(&session)?,
        token: config
            .server
            .resolved_proxy_token()
            .map(|token| HeaderValue::from_str(&token))
            .transpose()?,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base_url = format!("http://{}{}", listener.local_addr()?, capability);
    let openai_url = format!("{base_url}/v1");
    let app = Router::new().fallback(forward).with_state(relay);
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let mut child = Command::new(program);
    if agent == "codex-cli" {
        let base = toml::Value::String(openai_url.clone());
        child.arg("--config").arg(format!("openai_base_url={base}"));
    }
    child
        .args(args)
        .env("ANTHROPIC_BASE_URL", &base_url)
        .env("OPENAI_BASE_URL", &openai_url)
        .env("OPENAI_API_BASE", &openai_url)
        .env("GOOGLE_GEMINI_BASE_URL", &base_url)
        .env("GEMINI_API_BASE", &base_url)
        .env("EMBER_PROJECT", &project)
        .env("EMBER_AGENT", agent)
        .env("EMBER_SESSION", session)
        .kill_on_drop(true);

    let status = child
        .status()
        .await
        .with_context(|| format!("running {program}"));
    server.abort();
    let _ = server.await;
    let status = status?;
    if !status.success() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        #[cfg(unix)]
        let fallback = status.signal().map_or(1, |signal| 128 + signal);
        #[cfg(not(unix))]
        let fallback = 1;
        std::process::exit(status.code().unwrap_or(fallback));
    }
    Ok(())
}

fn daemon_origin(bind: &str) -> Result<String> {
    let address = match bind.parse::<SocketAddr>() {
        Ok(address) if address.ip().is_unspecified() => {
            let ip = if address.is_ipv6() {
                IpAddr::V6(Ipv6Addr::LOCALHOST)
            } else {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            };
            SocketAddr::new(ip, address.port()).to_string()
        }
        _ => bind.to_owned(),
    };
    let url = reqwest::Url::parse(&format!("http://{address}"))?;
    if url.port_or_known_default().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        bail!("invalid Ember daemon address");
    }
    Ok(url.origin().ascii_serialization())
}

async fn forward(State(relay): State<Relay>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let Some(uri) = parts
        .uri
        .path_and_query()
        .and_then(|uri| uri.as_str().strip_prefix(&relay.capability))
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !(uri.starts_with("/v1/") || uri.starts_with("/v1beta/")) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut headers = parts.headers;
    strip_hop_headers(&mut headers);
    headers.remove("host");
    let combined_session = headers
        .remove(X_EMBER_CONFIG)
        .and_then(|value| parse_combined_config(value.to_str().ok()?).session)
        .and_then(|session| HeaderValue::from_str(&session).ok());
    headers.remove(X_EMBER_PROJECT);
    if let Some(project) = relay.project {
        headers.insert(X_EMBER_PROJECT, project);
    }
    headers.insert(X_EMBER_AGENT, relay.agent);
    if ![X_EMBER_SESSION, "x-ember-conversation-id", "x-session-id"]
        .iter()
        .any(|name| headers.contains_key(*name))
    {
        headers.insert(X_EMBER_SESSION, combined_session.unwrap_or(relay.session));
    }
    headers.remove("x-ember-proxy-token");
    if let Some(mut token) = relay.token {
        token.set_sensitive(true);
        headers.insert("x-ember-proxy-token", token);
    }

    let response = relay
        .client
        .request(parts.method, format!("{}{}", relay.target, uri))
        .headers(headers)
        .body(reqwest::Body::wrap_stream(body.into_data_stream()))
        .send()
        .await;
    let Ok(upstream) = response else {
        return (StatusCode::BAD_GATEWAY, "could not reach Ember daemon").into_response();
    };
    let status = upstream.status();
    let mut headers = upstream.headers().clone();
    strip_hop_headers(&mut headers);
    let mut response = Response::new(Body::from_stream(upstream.bytes_stream()));
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn strip_hop_headers(headers: &mut HeaderMap) {
    let connection_fields: Vec<_> = headers
        .get_all("connection")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse::<axum::http::HeaderName>().ok())
        .collect();
    for name in connection_fields {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "transfer-encoding",
        "te",
        "trailer",
        "upgrade",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
    ] {
        headers.remove(name);
    }
}
