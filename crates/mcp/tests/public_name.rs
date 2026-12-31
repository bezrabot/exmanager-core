//! `/mcp` behind a public edge answers to the issuer's name and to loopback
//! names, and refuses any other `Host`: the transport's DNS-rebinding protection.

use exmanager_core::people::PersonId;
use exmanager_mcp::{
    callers::Callers,
    files::Files,
    server::{allowed_hosts, mcp_router},
};
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct Invented;

impl Callers for Invented {
    fn who(&self, headers: &http::HeaderMap) -> Option<PersonId> {
        (headers[http::header::AUTHORIZATION] == "Bearer invented")
            .then(|| PersonId("invented-person-1".into()))
    }
}

#[tokio::test]
async fn mcp_answers_to_the_public_name_and_to_loopback_only() {
    let temp = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let stop = CancellationToken::new();
    let router = mcp_router(
        Files::open(&temp.path().join("data")).unwrap(),
        Arc::new(Invented),
        http::HeaderValue::from_static("Bearer"),
        stop.clone(),
        || 0,
        allowed_hosts("https://mcp.example"),
    );
    let shutdown = stop.clone();
    tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    let client = reqwest::Client::new();
    let post = |host: &str| {
        client
            .post(&url)
            .header("Host", host)
            .header("Authorization", "Bearer invented")
            .header("Accept", "application/json, text/event-stream")
            .header("MCP-Protocol-Version", "2025-11-25")
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
    };
    for host in ["mcp.example", "localhost", "127.0.0.1"] {
        let status = post(host).send().await.unwrap().status();
        assert_ne!(status, reqwest::StatusCode::FORBIDDEN, "Host {host}");
    }
    let status = post("other.example").send().await.unwrap().status();
    assert_eq!(status, reqwest::StatusCode::FORBIDDEN);
    stop.cancel();
}
