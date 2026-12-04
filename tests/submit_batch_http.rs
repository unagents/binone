//! The batch / dry-run operations through both entries (GraphQL and MCP)
//! give the same result, and without a key nothing changes.

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::service::{ListFilter, Service};
use binone::store::Store;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::Arc;

#[path = "common/mock_openspec.rs"]
mod mock_openspec;
use mock_openspec::MockV2Server;

struct Server {
    base: String,
    svc: Arc<Service>,
}

/// A server without an openspec-mcp endpoint.
async fn start() -> Server {
    start_on(None).await
}

/// A server whose openspec-mcp endpoint is the mock `m` (when given).
async fn start_on(m: Option<&MockV2Server>) -> Server {
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["127.0.0.1/32".into()];
    let mut b = Boundaries::unconnected();
    if let Some(m) = m {
        cfg.openspec.endpoint = Some(m.url.clone());
        cfg.openspec.call_timeout_ms = 1_500;
        let remote = binone::openspec::from_config(&cfg).unwrap();
        b.openspec = remote.clone();
        b.requirements = remote;
    }
    let svc = Arc::new(
        Service::new(Arc::new(Store::open_in_memory().unwrap()), Arc::new(cfg), b).unwrap(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = binone::api::router(svc.clone());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    Server {
        base: format!("http://{addr}"),
        svc,
    }
}

async fn get_key(s: &Server) -> String {
    let v: Value = reqwest::Client::new()
        .post(format!("{}/key", s.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["key"].as_str().unwrap().to_string()
}

async fn gql(s: &Server, key: &str, query: &str, vars: Value) -> Value {
    reqwest::Client::new()
        .post(format!("{}/graphql", s.base))
        .bearer_auth(key)
        .json(&json!({ "query": query, "variables": vars }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

struct Mcp {
    url: String,
    key: String,
    session: Option<String>,
    next_id: u64,
}

fn rpc_body(text: &str) -> Value {
    for line in text.lines().filter_map(|l| l.strip_prefix("data:")) {
        if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
            return v;
        }
    }
    serde_json::from_str(text).unwrap_or(Value::Null)
}

impl Mcp {
    async fn open(s: &Server, key: &str) -> Mcp {
        let mut m = Mcp {
            url: format!("{}/mcp", s.base),
            key: key.to_string(),
            session: None,
            next_id: 1,
        };
        m.send(
            json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"test","version":"0"}}}),
        )
        .await;
        m.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        m
    }
    async fn send(&mut self, body: Value) -> Value {
        let mut rb = reqwest::Client::new()
            .post(&self.url)
            .bearer_auth(&self.key)
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if let Some(sid) = &self.session {
            rb = rb.header("mcp-session-id", sid);
        }
        let r = rb.send().await.unwrap();
        assert!(r.status().is_success(), "status {}", r.status());
        if let Some(sid) = r.headers().get("mcp-session-id") {
            self.session = Some(sid.to_str().unwrap().to_string());
        }
        rpc_body(&r.text().await.unwrap())
    }
    async fn call(&mut self, tool: &str, args: Value) -> (bool, Value) {
        self.next_id += 1;
        let v = self
            .send(
                json!({"jsonrpc":"2.0","id":self.next_id,"method":"tools/call",
                "params":{"name":tool,"arguments":args}}),
            )
            .await;
        let res = &v["result"];
        let text = res["content"][0]["text"].as_str().unwrap_or("null");
        (
            res["isError"].as_bool().unwrap_or(false),
            serde_json::from_str(text).unwrap_or(Value::String(text.into())),
        )
    }
}

const BATCH: &str = "mutation($items:[SubmitItemInput!]!){ submitRequests(items:$items){ ok results{ id ok code missing message } requests{ id lane version } } }";
const CHECK: &str = "query($id:String!,$v:Int!){ checkSubmitRequest(id:$id, version:$v){ id ok code missing message } }";

/// A draft made through the service's save, kept as a requirement of the
/// mock openspec-mcp.
async fn mk(s: &Server, _key: &str, title: &str, protocol: Option<&str>) -> (String, i64) {
    let d = s
        .svc
        .save_draft_routed(binone::service::SaveDraft {
            title: title.into(),
            project: "p".into(),
            kind: "task".into(),
            protocol: protocol.map(str::to_string),
            ..Default::default()
        })
        .await
        .unwrap();
    (d.id.as_str().to_string(), d.version.0)
}

/// (steps, update time) of each requirement of the mock: what the lanes
/// are made of now that binone keeps no row of its own.
fn lanes(mock: &MockV2Server) -> Vec<(String, i64)> {
    let mut v: Vec<_> = mock
        .state
        .lock()
        .unwrap()
        .requirements
        .iter()
        .map(|r| (r.status.clone(), r.updated_at))
        .collect();
    v.sort();
    v
}

/// (lane, version) of the rows of binone's table of requests.
fn db_lanes(s: &Server) -> Vec<(String, i64)> {
    let mut v: Vec<_> = s
        .svc
        .list_requests(&ListFilter::default())
        .unwrap()
        .into_iter()
        .map(|r| (r.lane.0, r.version.0))
        .collect();
    v.sort();
    v
}

#[tokio::test(flavor = "multi_thread")]
async fn graphql_and_mcp_give_the_same_refusal_and_change_nothing() {
    let mock = MockV2Server::start();
    mock.state.lock().unwrap().show_by_id = true;
    let s = start_on(Some(&mock)).await;
    let key = get_key(&s).await;
    let mut m = Mcp::open(&s, &key).await;
    let (a, av) = mk(&s, &key, "a", Some("spec-driven")).await;
    let (b, bv) = mk(&s, &key, "b", None).await;
    let before = lanes(&mock);

    let items = json!([{"id":a,"version":av},{"id":b,"version":bv}]);
    let g = gql(&s, &key, BATCH, json!({"items": items})).await;
    let (err, mj) = m.call("submit_requests", json!({"items": items})).await;
    assert!(!err, "{mj}");
    let gd = &g["data"]["submitRequests"];
    assert_eq!(gd["ok"], false, "{g}");
    assert_eq!(gd["results"], mj["results"], "{g} vs {mj}");
    assert_eq!(gd["results"][0]["ok"], true);
    assert_eq!(gd["results"][1]["code"], "incomplete");
    assert_eq!(gd["results"][1]["missing"], json!(["protocol"]));
    assert_eq!(gd["requests"], json!([]));
    assert_eq!(mj["requests"], json!([]));
    assert_eq!(lanes(&mock), before);
    assert!(mock
        .state
        .lock()
        .unwrap()
        .requirements
        .iter()
        .all(|r| r.status == "draft"));

    // dry run: same result from both entries, and no change
    let gc = gql(&s, &key, CHECK, json!({"id": b, "v": bv})).await;
    let (_, mc) = m
        .call("check_submit_request", json!({"id": b, "version": bv}))
        .await;
    assert_eq!(gc["data"]["checkSubmitRequest"], mc, "{gc} vs {mc}");
    assert_eq!(mc["code"], "incomplete");
    let gc = gql(&s, &key, CHECK, json!({"id": a, "v": av + 1})).await;
    assert_eq!(gc["data"]["checkSubmitRequest"]["code"], "version_conflict");
    assert_eq!(lanes(&mock), before);

    // the single submit error carries the same code and missing list
    let one = "mutation($id:String!,$v:Int!){ submitRequest(id:$id, version:$v){ lane } }";
    let g = gql(&s, &key, one, json!({"id": b, "v": bv})).await;
    let ext = &g["errors"][0]["extensions"];
    assert_eq!(ext["code"], "INVALID_INPUT");
    assert_eq!(ext["reason"], "incomplete");
    assert_eq!(ext["missing"], json!(["protocol"]));
    let (err, e) = m
        .call("submit_request", json!({"id": b, "version": bv}))
        .await;
    assert!(err);
    assert_eq!(e["error"]["code"], "invalid_input");
    assert_eq!(e["error"]["reason"], "incomplete");
    assert_eq!(e["error"]["missing"], json!(["protocol"]));
    assert_eq!(lanes(&mock), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn both_entries_turn_all_drafts_into_todos() {
    let mock = MockV2Server::start();
    mock.state.lock().unwrap().show_by_id = true;
    let s = start_on(Some(&mock)).await;
    let key = get_key(&s).await;
    let mut m = Mcp::open(&s, &key).await;
    let (a, av) = mk(&s, &key, "a", Some("x")).await;
    let (b, bv) = mk(&s, &key, "b", Some("x")).await;
    let g = gql(
        &s,
        &key,
        BATCH,
        json!({"items":[{"id":a,"version":av},{"id":b,"version":bv}]}),
    )
    .await;
    let gd = &g["data"]["submitRequests"];
    assert_eq!(gd["ok"], true, "{g}");
    assert_eq!(gd["requests"][0]["lane"], "todo");
    // the version answered is the requirement's update time after the change
    let b_at = mock
        .state
        .lock()
        .unwrap()
        .requirements
        .iter()
        .find(|r| r.id == b)
        .unwrap()
        .updated_at;
    assert!(b_at > bv, "the update time moved on");
    assert_eq!(gd["requests"][1]["version"], b_at);
    assert!(lanes(&mock).iter().all(|(st, _)| st == "open"));
    // the requirements in openspec-mcp are open
    let st: Vec<String> = mock
        .state
        .lock()
        .unwrap()
        .requirements
        .iter()
        .map(|r| r.status.clone())
        .collect();
    assert_eq!(st, vec!["open", "open"]);

    // MCP, fresh drafts
    let (c, cv) = mk(&s, &key, "c", Some("x")).await;
    let (_, r) = m
        .call("submit_requests", json!({"items":[{"id":c,"version":cv}]}))
        .await;
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["requests"][0]["lane"], "todo");

    // list carries the version
    let l = gql(&s, &key, "{ requests { id version lane } }", json!({})).await;
    assert!(l["data"]["requests"]
        .as_array()
        .unwrap()
        .iter()
        .all(|x| x["version"].as_i64().unwrap() >= 2));
    let (_, ml) = m.call("list_requests", json!({})).await;
    assert!(ml[0]["version"].is_i64(), "{ml}");

    // a repeated id / empty list: INVALID_INPUT / invalid_input
    let g = gql(&s, &key, BATCH, json!({"items":[]})).await;
    assert_eq!(g["errors"][0]["extensions"]["code"], "INVALID_INPUT");
    let (err, e) = m.call("submit_requests", json!({"items":[]})).await;
    assert!(err);
    assert_eq!(e["error"]["code"], "invalid_input");
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_valid_key_nothing_changes() {
    let mock = MockV2Server::start();
    mock.state.lock().unwrap().show_by_id = true;
    let s = start_on(Some(&mock)).await;
    let key = get_key(&s).await;
    let (a, av) = mk(&s, &key, "a", Some("x")).await;
    let before = lanes(&mock);
    let c = reqwest::Client::new();
    for k in [None, Some("bk_nope")] {
        let mut r = c
            .post(format!("{}/graphql", s.base))
            .json(&json!({"query": BATCH, "variables": {"items":[{"id":a,"version":av}]}}));
        if let Some(k) = k {
            r = r.bearer_auth(k);
        }
        assert_eq!(r.send().await.unwrap().status(), 401);
        let mut r = c
            .post(format!("{}/mcp", s.base))
            .header("accept", "application/json, text/event-stream")
            .json(
                &json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
                "name":"submit_requests","arguments":{"items":[{"id":a,"version":av}]}}}),
            );
        if let Some(k) = k {
            r = r.bearer_auth(k);
        }
        assert_eq!(r.send().await.unwrap().status(), 401);
    }
    assert_eq!(lanes(&mock), before);
}

/// Without an openspec-mcp endpoint the list, the todo change (one, many,
/// and its check) and the artifact read fail with "not connected" through
/// both entries, and nothing changes.
#[tokio::test]
async fn without_an_endpoint_both_entries_fail_with_not_connected() {
    let s = start().await;
    let key = get_key(&s).await;
    let mut m = Mcp::open(&s, &key).await;
    let d = s
        .svc
        .save_draft(binone::service::SaveDraft {
            title: "a".into(),
            project: "p".into(),
            kind: "task".into(),
            protocol: Some("x".into()),
            ..Default::default()
        })
        .unwrap();
    let (id, v) = (d.id.as_str().to_string(), d.version.0);
    let before = db_lanes(&s);
    let one = "mutation($id:String!,$v:Int!){ submitRequest(id:$id, version:$v){ lane } }";
    let art = r#"query($i:String!){ artifact(requestId:$i, artifactRef:"proposal") }"#;
    for (q, vars) in [
        ("{ requests { id } }", json!({})),
        (CHECK, json!({"id": id, "v": v})),
        (one, json!({"id": id, "v": v})),
        (BATCH, json!({"items":[{"id": id, "version": v}]})),
        (art, json!({"i": id})),
    ] {
        let g = gql(&s, &key, q, vars).await;
        assert_eq!(
            g["errors"][0]["extensions"]["code"], "EXTERNAL_UNAVAILABLE",
            "{q}: {g}"
        );
        assert!(
            g["errors"][0]["message"]
                .as_str()
                .unwrap()
                .contains("not_connected"),
            "{q}: {g}"
        );
    }
    for (tool, args) in [
        ("list_requests", json!({})),
        ("check_submit_request", json!({"id": id, "version": v})),
        ("submit_request", json!({"id": id, "version": v})),
        (
            "submit_requests",
            json!({"items":[{"id": id, "version": v}]}),
        ),
        (
            "get_artifact",
            json!({"request_id": id, "artifact_ref": "proposal"}),
        ),
    ] {
        let (err, e) = m.call(tool, args).await;
        assert!(err, "{tool}: {e}");
        assert_eq!(e["error"]["code"], "external_unavailable", "{tool}: {e}");
        assert!(
            e["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not_connected"),
            "{tool}: {e}"
        );
    }
    assert_eq!(db_lanes(&s), before);
    assert_eq!(before, vec![("draft".into(), v)]);
}
