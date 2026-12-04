use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use binone::boundary::Boundaries;
use binone::config::Config;
use binone::service::Service;
use binone::store::Store;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

fn service(store: Store) -> Arc<Service> {
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["203.0.113.0/24".into()];
    Arc::new(Service::new(Arc::new(store), Arc::new(cfg), Boundaries::unconnected()).unwrap())
}

#[path = "common/mock_openspec.rs"]
mod mock_openspec;
use mock_openspec::MockV2Server;

/// A service whose openspec-mcp endpoint is the mock `m`.
fn service_on_mock(store: Store, m: &MockV2Server) -> Arc<Service> {
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["203.0.113.0/24".into()];
    cfg.openspec.endpoint = Some(m.url.clone());
    cfg.openspec.call_timeout_ms = 1_500;
    let mut b = Boundaries::unconnected();
    let remote = binone::openspec::from_config(&cfg).unwrap();
    b.openspec = remote.clone();
    b.requirements = remote;
    Arc::new(Service::new(Arc::new(store), Arc::new(cfg), b).unwrap())
}

fn router() -> Router {
    binone::api::router(service(Store::open_in_memory().unwrap()))
}

async fn send(r: &Router, peer: &str, req: Request<Body>) -> (StatusCode, Value) {
    let mut req = req;
    let addr: SocketAddr = format!("{peer}:50000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    let res = r.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn key_req() -> Request<Body> {
    Request::post("/key").body(Body::empty()).unwrap()
}

fn gql_req(key: Option<&str>, query: &str, vars: Value) -> Request<Body> {
    let mut b = Request::post("/graphql").header(header::CONTENT_TYPE, "application/json");
    if let Some(k) = key {
        b = b.header(header::AUTHORIZATION, format!("Bearer {k}"));
    }
    b.body(Body::from(
        json!({"query": query, "variables": vars}).to_string(),
    ))
    .unwrap()
}

async fn get_key(r: &Router) -> String {
    let (s, v) = send(r, "203.0.113.3", key_req()).await;
    assert_eq!(s, StatusCode::OK);
    v["key"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn key_in_range_is_issued() {
    let r = router();
    let k = get_key(&r).await;
    assert!(!k.is_empty());
}

#[tokio::test]
async fn key_out_of_range_is_403() {
    let r = router();
    let (s, _) = send(&r, "198.51.100.9", key_req()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
}

async fn send_raw(r: &Router, peer: &str, req: Request<Body>) -> (StatusCode, String) {
    let mut req = req;
    let addr: SocketAddr = format!("{peer}:50000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    let res = r.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

#[tokio::test]
async fn key_out_of_range_is_403_with_a_japanese_reason() {
    let r = router();
    let (s, body) = send_raw(&r, "198.51.100.9", key_req()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert!(body.contains("発行できません"), "{body}");
}

#[tokio::test]
async fn key_with_a_host_outside_the_list_is_403_even_from_an_allowed_ip() {
    let r = router();
    for host in ["evil.example.test", "192.0.2.10:47610"] {
        let req = Request::post("/key")
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap();
        let (s, body) = send_raw(&r, "203.0.113.3", req).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{host}");
        assert!(body.contains("Host"), "{body}");
    }
    let req = Request::post("/key")
        .header(header::HOST, "localhost:47610")
        .body(Body::empty())
        .unwrap();
    let (s, _) = send_raw(&r, "203.0.113.3", req).await;
    assert_eq!(s, StatusCode::OK);
}

fn mcp_init(key: Option<&str>, host: &str) -> Request<Body> {
    let mut b = Request::post("/mcp")
        .header(header::HOST, host)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    if let Some(k) = key {
        b = b.header(header::AUTHORIZATION, format!("Bearer {k}"));
    }
    b.body(Body::from(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
    ))
    .unwrap()
}

#[tokio::test]
async fn keyed_graphql_and_mcp_work_from_outside_ip_and_host() {
    let r = router();
    let k = get_key(&r).await;
    // 198.51.100.9 is outside allowed_ranges; the Host is not in allowed_hosts.
    let mut req = gql_req(Some(&k), "{ serverInfo { version } }", json!({}));
    req.headers_mut()
        .insert(header::HOST, "far.example.test:47610".parse().unwrap());
    let (s, v) = send(&r, "198.51.100.9", req).await;
    assert_eq!(s, StatusCode::OK);
    assert!(v["data"]["serverInfo"]["version"].is_string(), "{v}");
    let (s, _) = send(&r, "198.51.100.9", mcp_init(Some(&k), "far.example.test")).await;
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn keyless_or_bad_key_is_401_from_any_source() {
    let r = router();
    for peer in ["203.0.113.3", "198.51.100.9"] {
        let mut req = gql_req(None, "{ serverInfo { version } }", json!({}));
        req.headers_mut()
            .insert(header::HOST, "far.example.test".parse().unwrap());
        assert_eq!(send(&r, peer, req).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            send(&r, peer, mcp_init(None, "far.example.test")).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send(&r, peer, mcp_init(Some("nope"), "far.example.test"))
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
    }
}

#[tokio::test]
async fn graphql_without_key_is_401() {
    let r = router();
    let (s, _) = send(
        &r,
        "203.0.113.3",
        gql_req(None, "{ serverInfo { version } }", json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn graphql_with_invalid_key_is_401() {
    let r = router();
    let (s, _) = send(
        &r,
        "203.0.113.3",
        gql_req(Some("nope"), "{ serverInfo { version } }", json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

#[tokio::test(flavor = "multi_thread")]
async fn unauthorized_call_does_not_change_state() {
    let mock = MockV2Server::start();
    let r = binone::api::router(service_on_mock(Store::open_in_memory().unwrap(), &mock));
    let k = get_key(&r).await;
    let m = "mutation($i: SaveDraftInput!){ saveDraft(input:$i){ id } }";
    let (s, _) = send(
        &r,
        "203.0.113.3",
        gql_req(None, m, json!({"i": {"title": "x"}})),
    )
    .await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    let (_, v) = send(
        &r,
        "203.0.113.3",
        gql_req(Some(&k), "{ requests { id } }", json!({})),
    )
    .await;
    assert_eq!(v["data"]["requests"].as_array().unwrap().len(), 0, "{v}");
    assert_eq!(mock.requirement_count(), 0);
}

#[tokio::test]
async fn server_info_returns_version() {
    let r = router();
    let k = get_key(&r).await;
    let (s, v) = send(
        &r,
        "203.0.113.3",
        gql_req(
            Some(&k),
            "query { serverInfo { version contentBackend contentSupported contentMissingTools contentDetail } }",
            json!({}),
        ),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    let i = &v["data"]["serverInfo"];
    assert_eq!(i["version"], "0.1.0");
    // no openspec-mcp endpoint: requirement, cannot save, says why
    assert_eq!(i["contentBackend"], "requirement", "{v}");
    assert_eq!(i["contentSupported"], false, "{v}");
    assert_eq!(i["contentMissingTools"], json!([]), "{v}");
    assert!(
        i["contentDetail"]
            .as_str()
            .unwrap()
            .contains("not_connected"),
        "{v}"
    );
}

/// A request made through the service's save, kept as a requirement of the
/// mock openspec-mcp.
async fn seed(svc: &Service, title: &str, project: &str, kind: &str, tags: &[&str]) {
    svc.save_draft_routed(binone::service::SaveDraft {
        title: title.into(),
        project: project.into(),
        kind: kind.into(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
        ..Default::default()
    })
    .await
    .unwrap();
}

const SAVE: &str =
    "mutation($i: SaveDraftInput!){ saveDraft(input:$i){ id version lane title tags protocol } }";

/// Without an openspec-mcp endpoint, `saveDraft` (new or edited) fails with
/// "not connected" and adds no request to binone's database.
#[tokio::test]
async fn draft_save_without_an_endpoint_fails_and_keeps_nothing() {
    let svc = service(Store::open_in_memory().unwrap());
    let r = binone::api::router(svc.clone());
    let k = get_key(&r).await;
    let p = "203.0.113.3";
    for i in [
        json!({"title": "a", "project": "p1", "kind": "feature", "tags": ["x"]}),
        json!({"id": "r-1", "version": 1, "title": "b", "project": "p1"}),
    ] {
        let (s, v) = send(&r, p, gql_req(Some(&k), SAVE, json!({ "i": i }))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            v["errors"][0]["extensions"]["code"], "EXTERNAL_UNAVAILABLE",
            "{v}"
        );
        assert!(
            v["errors"][0]["message"]
                .as_str()
                .unwrap()
                .contains("not_connected"),
            "{v}"
        );
        assert!(
            v["data"].is_null() || v["data"]["saveDraft"].is_null(),
            "{v}"
        );
    }
    assert!(svc.store().all_requests().unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn list_filters_or_within_and_across() {
    let mock = MockV2Server::start();
    let svc = service_on_mock(Store::open_in_memory().unwrap(), &mock);
    let r = binone::api::router(svc.clone());
    let k = get_key(&r).await;
    let p = "203.0.113.3";
    mock.state.lock().unwrap().show_by_id = true;
    let combos = [
        ("p1", "feature", vec!["a"]),
        ("p1", "bug", vec!["b"]),
        ("p2", "feature", vec!["a", "b"]),
    ];
    for (proj, kind, tags) in &combos {
        seed(&svc, "t", proj, kind, tags).await;
    }
    assert_eq!(mock.requirement_count(), 3);
    // the list reads the managed items from the body of each requirement
    {
        let mut st = mock.state.lock().unwrap();
        let ids: Vec<String> = st.requirements.iter().map(|r| r.id.clone()).collect();
        for (id, (proj, kind, tags)) in ids.iter().zip(&combos) {
            st.manage_requirement(id, proj, kind, tags);
        }
    }
    let q = "query($f: RequestFilter){ requests(filter:$f){ project kind } }";
    let count = |v: &Value| v["data"]["requests"].as_array().unwrap().len();
    let (_, v) = send(
        &r,
        p,
        gql_req(Some(&k), q, json!({"f": {"kinds": ["feature", "bug"]}})),
    )
    .await;
    assert_eq!(count(&v), 3);
    let (_, v) = send(
        &r,
        p,
        gql_req(
            Some(&k),
            q,
            json!({"f": {"project": "p1", "kinds": ["feature"]}}),
        ),
    )
    .await;
    assert_eq!(count(&v), 1);
    let (_, v) = send(
        &r,
        p,
        gql_req(Some(&k), q, json!({"f": {"tags": ["a", "b"]}})),
    )
    .await;
    assert_eq!(count(&v), 3);
    let (_, v) = send(
        &r,
        p,
        gql_req(Some(&k), q, json!({"f": {"project": "p2", "tags": ["b"]}})),
    )
    .await;
    assert_eq!(count(&v), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn data_and_keys_survive_reopen() {
    let mock = MockV2Server::start();
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("t.db");
    let svc = service_on_mock(Store::open(&db).unwrap(), &mock);
    let r = binone::api::router(svc.clone());
    let k = get_key(&r).await;
    mock.state.lock().unwrap().show_by_id = true;
    seed(&svc, "keep", "", "", &[]).await;
    drop(r);
    drop(svc);
    let r2 = binone::api::router(service_on_mock(Store::open(&db).unwrap(), &mock));
    let (s, v) = send(
        &r2,
        "203.0.113.3",
        gql_req(Some(&k), "{ requests { title } }", json!({})),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["data"]["requests"][0]["title"], "keep");
}
