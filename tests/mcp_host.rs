//! `/mcp` is guarded by the key alone: any `Host` is served with a key, 401
//! without one. (`[http] allowed_hosts` applies to `POST /key` only.)

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::service::Service;
use binone::store::Store;
use std::net::SocketAddr;
use std::sync::Arc;

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;

/// Status of an `initialize` call that carries `host` and (optionally) a key.
async fn call(hosts: Option<Vec<&str>>, host: &str, with_key: bool) -> u16 {
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["127.0.0.1/32".into()];
    if let Some(h) = hosts {
        cfg.http.allowed_hosts = h.into_iter().map(String::from).collect();
    }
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
    let mut r = reqwest::Client::new()
        .post(format!("http://{addr}/mcp"))
        .header("Host", host)
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    if with_key {
        r = r.header("Authorization", format!("Bearer {}", key.expose()));
    }
    r.body(INIT).send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn keyed_mcp_is_served_for_any_host() {
    // `[http] allowed_hosts` does not apply to /mcp.
    assert_eq!(call(None, "127.0.0.1:47610", true).await, 200);
    assert_eq!(call(None, "binone.example.test:47610", true).await, 200);
    assert_eq!(call(None, "192.0.2.10:47610", true).await, 200);
    let hosts = Some(vec!["127.0.0.1"]);
    assert_eq!(call(hosts, "other.example.test", true).await, 200);
    assert_eq!(call(Some(vec![]), "binone.example.test", true).await, 200);
}

#[tokio::test]
async fn keyless_mcp_is_401_for_any_host() {
    assert_eq!(call(None, "127.0.0.1:47610", false).await, 401);
    assert_eq!(call(None, "binone.example.test", false).await, 401);
}
