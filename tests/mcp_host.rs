//! `/mcp` checks the `Host` header against `[http] allowed_hosts` (default:
//! loopback only). The key and Origin checks stay in force either way.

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
async fn default_config_accepts_loopback_and_refuses_other_hosts() {
    assert_eq!(call(None, "127.0.0.1:47610", true).await, 200);
    assert_eq!(call(None, "localhost:47610", true).await, 200);
    assert_eq!(call(None, "binone.example.test:47610", true).await, 403);
    assert_eq!(call(None, "192.0.2.10:47610", true).await, 403);
}

#[tokio::test]
async fn configured_host_is_accepted_and_others_stay_refused() {
    let hosts = Some(vec!["127.0.0.1", "binone.example.test:47610"]);
    assert_eq!(
        call(hosts.clone(), "binone.example.test:47610", true).await,
        200
    );
    assert_eq!(
        call(hosts.clone(), "other.example.test:47610", true).await,
        403
    );
    assert_eq!(call(hosts, "127.0.0.1:47610", true).await, 200);
}

#[tokio::test]
async fn empty_host_list_does_not_switch_the_check_off() {
    assert_eq!(
        call(Some(vec![]), "binone.example.test:47610", true).await,
        403
    );
    assert_eq!(call(Some(vec![]), "127.0.0.1:47610", true).await, 200);
}

#[tokio::test]
async fn an_allowed_host_still_needs_a_key() {
    let hosts = Some(vec!["binone.example.test"]);
    assert_eq!(call(hosts, "binone.example.test", false).await, 401);
}
