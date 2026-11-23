//! Remote clients reach `/mcp` under the server's own host name; the key is
//! the guard, so a non-loopback `Host` header must not be refused.

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::service::Service;
use binone::store::Store;
use std::net::SocketAddr;
use std::sync::Arc;

#[tokio::test]
async fn mcp_accepts_a_non_loopback_host_header() {
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["127.0.0.1/32".into()];
    let svc = Arc::new(
        Service::new(
            Arc::new(Store::open_in_memory().unwrap()),
            Arc::new(cfg),
            Boundaries::unconnected(),
        )
        .unwrap(),
    );
    let key = svc
        .issue_key("127.0.0.1".parse().unwrap())
        .unwrap()
        .unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = binone::api::router(svc);
    tokio::spawn(async move {
        axum::serve(l, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });
    let r = reqwest::Client::new()
        .post(format!("http://{addr}/mcp"))
        .header("Host", "binone-host.example:47610")
        .header("Authorization", format!("Bearer {}", key.expose()))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream")
        .body(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200, "Host check must not block remote clients");
}
