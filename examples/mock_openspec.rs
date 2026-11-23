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
//! keeps its data in memory, and runs until it is killed. It has the 1.0.0
//! form (`list`/`new`/`status`) by default; `MOCK_OPENSPEC_FORM=v2` gives the
//! newer form (`list` with `artifact`/`filter`, `create`, `change`, `update`, `show`, `status`;
//! 2.0.0, whose `show` reads by change only). `MOCK_OPENSPEC_FORM=v21` is 2.1.0: its `show` also takes `id`.

#[path = "../tests/common/mock_openspec.rs"]
mod mock_openspec;

use mock_openspec::{Mock, MockV2, Received, StateV2};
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
    let received = Received::default();
    let form = std::env::var("MOCK_OPENSPEC_FORM").unwrap_or_default();
    let router = if form == "v2" || form == "v21" {
        let state = Arc::new(Mutex::new(StateV2::default()));
        state.lock().unwrap().show_by_id = form == "v21";
        let service: StreamableHttpService<MockV2, LocalSessionManager> =
            StreamableHttpService::new(
                move || Ok(MockV2::with_state(state.clone(), received.clone())),
                Default::default(),
                StreamableHttpServerConfig::default(),
            );
        axum::Router::new().nest_service("/mcp", service)
    } else {
        let changes = Arc::new(Mutex::new(Vec::new()));
        let service: StreamableHttpService<Mock, LocalSessionManager> = StreamableHttpService::new(
            move || Ok(Mock::with_state(changes.clone(), received.clone())),
            Default::default(),
            StreamableHttpServerConfig::default(),
        );
        axum::Router::new().nest_service("/mcp", service)
    };
    println!("http://{}/mcp", listener.local_addr().unwrap());
    axum::serve(listener, router).await.unwrap();
}
