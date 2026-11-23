//! A stand-in for openspec-mcp (same input and answer shapes as the real one,
//! see `tests/common/mock_openspec.rs`) for running `tests/live_openspec.rs`
//! without a real openspec-mcp:
//!
//! ```text
//! cargo run --example mock_openspec            # prints http://127.0.0.1:<port>/mcp
//! BINONE_LIVE_OPENSPEC_ENDPOINT=<that url> cargo test --test live_openspec -- --ignored --nocapture
//! ```
//!
//! Binds 127.0.0.1 only (port from `MOCK_OPENSPEC_PORT`, default: any free one),
//! keeps its changes in memory, and runs until it is killed.

#[path = "../tests/common/mock_openspec.rs"]
mod mock_openspec;

use mock_openspec::{Mock, Received};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::sync::{Arc, Mutex};

#[tokio::main]
async fn main() {
    let port: u16 = std::env::var("MOCK_OPENSPEC_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .expect("bind");
    let changes = Arc::new(Mutex::new(Vec::new()));
    let received = Received::default();
    let service: StreamableHttpService<Mock, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(Mock::with_state(changes.clone(), received.clone())),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    let router = axum::Router::new().nest_service("/mcp", service);
    println!("http://{}/mcp", listener.local_addr().unwrap());
    axum::serve(listener, router).await.unwrap();
}
