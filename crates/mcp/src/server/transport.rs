//! Loopback HTTP transport and the per-request sign-in gate.

use super::{Caller, ExManager};
use crate::callers::{Callers, OAuth};
use crate::files::Files;
use crate::oauth;
use axum::extract::{Request, State};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use exmanager_core::Millis;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

/// Lets a request in only when [`Callers`] knows who sends it.
async fn gate(
    State((callers, challenge)): State<(Arc<dyn Callers>, http::HeaderValue)>,
    mut request: Request,
    next: Next,
) -> Response {
    let authorization = request.headers().contains_key(http::header::AUTHORIZATION);
    let headers = request.headers().clone();
    let person = tokio::task::spawn_blocking(move || callers.who(&headers))
        .await
        .ok()
        .flatten();
    match person {
        Some(person) => {
            let mut credential = http::HeaderMap::new();
            if let Some(mut token) = request.headers_mut().remove(http::header::AUTHORIZATION) {
                token.set_sensitive(true);
                credential.insert(http::header::AUTHORIZATION, token);
            }
            request
                .extensions_mut()
                .insert(super::events::Credential(credential));
            request.headers_mut().remove(http::header::COOKIE);
            request.extensions_mut().insert(Caller(person));
            next.run(request).await
        }
        None => {
            let challenge = if authorization {
                http::HeaderValue::from_str(&format!(
                    "{}, error=\"invalid_token\"",
                    challenge.to_str().unwrap_or("Bearer"),
                ))
                .unwrap_or(challenge)
            } else {
                challenge
            };
            (
                http::StatusCode::UNAUTHORIZED,
                [(http::header::WWW_AUTHENTICATE, challenge)],
            )
                .into_response()
        }
    }
}

/// Serve `/mcp` on `listener` until `stop` is cancelled. Both the protocol
/// 2026-07-28 and the older ones with `initialize` are answered there.
pub async fn serve(
    listener: TcpListener,
    files: Files,
    oauth: OAuth,
    stop: CancellationToken,
) -> std::io::Result<()> {
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(std::io::Error::other("MCP must listen on loopback"));
    }
    let now = || chrono::Utc::now().timestamp_millis();
    let page = super::page::routes(files.clone(), oauth.clone(), now);
    let router = mcp_router(
        files,
        Arc::new(oauth.clone()),
        oauth.challenge(),
        stop.child_token(),
        now,
        allowed_hosts(oauth.issuer()),
    )
    .merge(page)
    .merge(oauth::http::routes(oauth));
    axum::serve(listener, router)
        .with_graceful_shutdown(async move { stop.cancelled_owned().await })
        .await
}

/// The names `/mcp` answers to: the loopback names of the transport's
/// DNS-rebinding protection, and the public one, the authority of `issuer`.
pub fn allowed_hosts(issuer: &str) -> Vec<String> {
    let mut hosts = StreamableHttpServerConfig::default().allowed_hosts;
    hosts.push(
        issuer
            .split_once("://")
            .map_or(issuer, |(_, name)| name)
            .to_owned(),
    );
    hosts
}

/// Compose the protected MCP transport with a caller resolver and the names
/// it answers to. Tests use invented callers here; the binary always uses OAuth.
pub fn mcp_router(
    files: Files,
    callers: Arc<dyn Callers>,
    challenge: http::HeaderValue,
    stop: CancellationToken,
    now: fn() -> Millis,
    hosts: Vec<String>,
) -> axum::Router {
    let mut server = ExManager::new(files, now).with_callers(callers.clone());
    server.events = super::events::Events::new(
        stop.child_token(),
        std::env::var("EXMANAGER_WEBHOOK_HOSTS").unwrap_or_default(),
    );
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(hosts)
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        .with_cancellation_token(stop.child_token());
    let service: StreamableHttpService<ExManager, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(server.clone()), Default::default(), config);
    axum::Router::new()
        .route_service("/mcp", service)
        .layer(from_fn_with_state((callers, challenge), gate))
}

#[cfg(test)]
mod tests {
    use super::allowed_hosts;

    #[test]
    fn the_issuers_authority_joins_the_loopback_names() {
        assert_eq!(
            allowed_hosts("https://mcp.example"),
            ["localhost", "127.0.0.1", "::1", "mcp.example"]
        );
        assert!(allowed_hosts("http://[::1]:42").contains(&"[::1]:42".to_owned()));
    }
}
