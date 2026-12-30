//! `exmanager-mcp --tokens FILE [--port N]`: listens on 127.0.0.1 only.

use exmanager_mcp::book::Book;
use exmanager_mcp::callers::{Callers, parse_tokens};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

fn arg(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = arg("--tokens").ok_or("usage: exmanager-mcp --tokens FILE [--port N]")?;
    let port: u16 = arg("--port").map_or(Ok(8730), |p| p.parse())?;
    let (tokens, warnings) = parse_tokens(&std::fs::read_to_string(&path)?);
    for warning in warnings {
        eprintln!("warning: {warning}");
    }
    let callers: Arc<dyn Callers> = Arc::new(tokens);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    eprintln!("ExManager MCP on http://{}/mcp", listener.local_addr()?);
    let stop = CancellationToken::new();
    let on_signal = stop.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        on_signal.cancel();
    });
    exmanager_mcp::server::serve(listener, Book::default(), callers, stop).await?;
    Ok(())
}
