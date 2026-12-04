//! End-to-end checks of the HTTP entries (`/key`, `/graphql`, `/mcp`) over a
//! real loopback listener, plus the openspec-mcp binding and key-leak checks.

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::openspec::{OpenSpecRemote, RemoteConfig};
use binone::service::Service;
use binone::store::Store;
use serde_json::{json, Value};
use std::io::Write;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> LogBuf {
        self.clone()
    }
}

/// One global TRACE-level subscriber recording every log line of this binary.
fn log_buf() -> &'static LogBuf {
    static BUF: OnceLock<LogBuf> = OnceLock::new();
    BUF.get_or_init(|| {
        let b = LogBuf::default();
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(b.clone())
            .with_ansi(false)
            .init();
        b
    })
}

struct Server {
    base: String,
    svc: Arc<Service>,
}

async fn start_with(origins: &[&str], boundaries: Boundaries) -> Server {
    log_buf();
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["127.0.0.1/32".into()];
    cfg.http.allowed_origins = origins.iter().map(|s| s.to_string()).collect();
    let svc = Arc::new(
        Service::new(
            Arc::new(Store::open_in_memory().unwrap()),
            Arc::new(cfg),
            boundaries,
        )
        .unwrap(),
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

async fn start() -> Server {
    start_with(&[], Boundaries::unconnected()).await
}

async fn get_key(s: &Server) -> String {
    let r = reqwest::Client::new()
        .post(format!("{}/key", s.base))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    v["key"].as_str().unwrap().to_string()
}

async fn gql(s: &Server, key: &str, query: &str, vars: Value) -> Value {
    let r = reqwest::Client::new()
        .post(format!("{}/graphql", s.base))
        .bearer_auth(key)
        .json(&json!({ "query": query, "variables": vars }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    r.json().await.unwrap()
}

/// A minimal MCP client over Streamable HTTP (JSON-RPC; replies are plain JSON
/// or a single SSE `data:` event).
struct Mcp {
    url: String,
    key: String,
    session: Option<String>,
    next_id: u64,
}

fn rpc_body(text: &str) -> Value {
    if let Some(line) = text.lines().find_map(|l| l.strip_prefix("data:")) {
        if !line.trim().is_empty() {
            return serde_json::from_str(line.trim()).unwrap();
        }
    }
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
        let init = m
            .send(
                json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"test","version":"0"}}}),
            )
            .await;
        assert!(init["result"]["serverInfo"].is_object(), "{init}");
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

    /// (is_error, parsed JSON text of the first content item)
    async fn call(&mut self, tool: &str, args: Value) -> (bool, Value) {
        self.next_id += 1;
        let v = self
            .send(
                json!({"jsonrpc":"2.0","id":self.next_id,"method":"tools/call",
                "params":{"name":tool,"arguments":args}}),
            )
            .await;
        let res = &v["result"];
        assert!(res.is_object(), "{v}");
        let text = res["content"][0]["text"].as_str().unwrap_or("null");
        (
            res["isError"].as_bool().unwrap_or(false),
            serde_json::from_str(text).unwrap_or(Value::String(text.into())),
        )
    }
}

#[tokio::test]
async fn mcp_requires_key_and_allowed_origin() {
    let s = start_with(&["http://ok.example"], Boundaries::unconnected()).await;
    let c = reqwest::Client::new();
    let url = format!("{}/mcp", s.base);
    let body = json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
        "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}});
    let post = |b: &Value| {
        c.post(&url)
            .header("accept", "application/json, text/event-stream")
            .json(b)
    };
    assert_eq!(post(&body).send().await.unwrap().status(), 401);
    assert_eq!(
        post(&body)
            .bearer_auth("bk_nope")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    let key = get_key(&s).await;
    assert_eq!(
        post(&body)
            .bearer_auth(&key)
            .header("origin", "http://evil.example")
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
    let ok = post(&body)
        .bearer_auth(&key)
        .header("origin", "http://ok.example")
        .send()
        .await
        .unwrap();
    assert!(ok.status().is_success(), "{}", ok.status());
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_tools_share_the_service_with_graphql() {
    let s = start().await;
    let key = get_key(&s).await;
    let mut m = Mcp::open(&s, &key).await;

    let tools = m
        .send(json!({"jsonrpc":"2.0","id":99,"method":"tools/list"}))
        .await;
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for n in [
        "save_draft",
        "submit_request",
        "list_requests",
        "get_request",
        "get_artifact",
        "decide_approval",
        "answer_question",
        "list_notifications",
        "create_project",
        "list_projects",
        "conversation_link",
        "relay_memory",
    ] {
        assert!(names.contains(&n), "missing tool {n}: {names:?}");
    }
    // settings and the MCP config are GraphQL-only
    assert!(!names.iter().any(|n| n.contains("settings")));

    // without an openspec-mcp endpoint a draft is not saved anywhere
    let (err, e) = m
        .call(
            "save_draft",
            json!({"title":"t","project":"p","kind":"task","protocol":"spec-driven","body":"# b"}),
        )
        .await;
    assert!(err, "{e}");
    assert_eq!(e["error"]["code"], "external_unavailable", "{e}");
    assert!(
        e["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not_connected"),
        "{e}"
    );
    assert!(s.svc.store().all_requests().unwrap().is_empty());
    let (err, i) = m.call("server_info", json!({})).await;
    assert!(!err, "{i}");
    assert_eq!(i["content_backend"], "requirement", "{i}");
    assert_eq!(i["content_supported"], false, "{i}");
    assert!(
        i["content_detail"]
            .as_str()
            .unwrap()
            .contains("not_connected"),
        "{i}"
    );
    // without an endpoint the list, the todo change and its check, and the
    // artifact read fail with not_connected
    for (tool, args) in [
        ("list_requests", json!({})),
        ("list_request_lanes", json!({})),
        ("check_submit_request", json!({"id": "x", "version": 1})),
        ("submit_request", json!({"id": "x", "version": 1})),
        (
            "submit_requests",
            json!({"items": [{"id": "x", "version": 1}]}),
        ),
        (
            "get_artifact",
            json!({"request_id": "x", "artifact_ref": "proposal"}),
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

    // the other tools, on a server connected to the mock openspec-mcp
    let mock = MockServer::start();
    mock.state.lock().unwrap().show_by_id = true;
    let s = start_against(&mock).await;
    let key = get_key(&s).await;
    let mut m = Mcp::open(&s, &key).await;
    // a draft kept as a requirement for the other tools
    let d = s
        .svc
        .save_draft_routed(binone::service::SaveDraft {
            title: "t".into(),
            project: "p".into(),
            kind: "task".into(),
            protocol: Some("spec-driven".into()),
            body: "# b".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let id = d.id.as_str().to_string();
    let ver = d.version.0;

    // a stale submit is a conflict, with the same code GraphQL uses
    let (err, e) = m
        .call("submit_request", json!({"id": id, "version": ver + 5}))
        .await;
    assert!(err);
    assert_eq!(e["error"]["code"], "conflict", "{e}");
    let (err, r) = m
        .call("submit_request", json!({"id": id, "version": ver}))
        .await;
    assert!(!err, "{r}");
    assert_eq!(r["lane"], "todo");

    // the list says what the requirement says, and binone keeps no row
    let v = gql(&s, &key, "{ requests { id lane } }", json!({})).await;
    assert_eq!(
        v["data"]["requests"],
        json!([{"id": id, "lane": "todo"}]),
        "{v}"
    );
    assert!(s.svc.store().get_request(&d.id).unwrap().is_none());
    // from here the mock cannot `show` by id (2.0.0)
    mock.state.lock().unwrap().show_by_id = false;

    // failure to read an external source is reported (for the request kept
    // as a requirement, as the detail reads it)
    mock.state
        .lock()
        .unwrap()
        .put_requirement("p", &id, "t", "open", None, "# b");
    let (_, det) = m.call("get_request", json!({"id": id})).await;
    assert!(
        !det["missing_sources"].as_array().unwrap().is_empty(),
        "{det}"
    );
    let (err, e) = m
        .call(
            "get_artifact",
            json!({"request_id": id, "artifact_ref": "proposal"}),
        )
        .await;
    assert!(err);
    assert_eq!(e["error"]["code"], "not_found", "{e}");
    let (err, e) = m.call("relay_memory", json!({"tool": "recall"})).await;
    assert!(err);
    assert_eq!(e["error"]["code"], "external_unavailable", "{e}");

    // a 2.1 peer lists it
    mock.state.lock().unwrap().show_by_id = true;
    let (_, l) = m.call("list_requests", json!({})).await;
    assert_eq!(l.as_array().map(|a| a.len()), Some(1), "{l}");
    assert_eq!(l[0]["id"], id, "{l}");
    let (err, _) = m.call("create_project", json!({"name":"proj-a"})).await;
    assert!(!err);
    let (_, p) = m.call("list_projects", json!({})).await;
    assert_eq!(p, json!(["p", "proj-a"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn graphql_covers_the_remaining_operations() {
    let mock = MockServer::start();
    let s = start_against(&mock).await;
    let key = get_key(&s).await;

    let v = gql(
        &s,
        &key,
        r#"mutation { createProject(name: "pj") }"#,
        json!({}),
    )
    .await;
    assert_eq!(v["data"]["createProject"], "pj", "{v}");
    let v = gql(&s, &key, "{ projects }", json!({})).await;
    assert_eq!(v["data"]["projects"], json!(["pj"]));

    let v = gql(
        &s,
        &key,
        "{ settings agentMcpConfig notifications }",
        json!({}),
    )
    .await;
    assert!(v["errors"].is_null(), "{v}");
    assert_eq!(v["data"]["agentMcpConfig"]["path"], "/mcp");
    assert_eq!(
        v["data"]["settings"]["allowed_ranges"],
        json!(["127.0.0.1/32"])
    );

    // settings: edit and read back
    let mut st = v["data"]["settings"]["settings"].clone();
    st["scheduler_interval_secs"] = json!(77);
    let v = gql(
        &s,
        &key,
        "mutation($s: JSON!){ updateSettings(settings: $s) }",
        json!({"s": st}),
    )
    .await;
    assert_eq!(
        v["data"]["updateSettings"]["settings"]["scheduler_interval_secs"], 77,
        "{v}"
    );
    let v = gql(
        &s,
        &key,
        "mutation($s: JSON!){ updateSettings(settings: $s) }",
        json!({"s": {"lanes": [], "kinds": [], "scheduler_interval_secs": 5}}),
    )
    .await;
    assert_eq!(v["errors"][0]["extensions"]["code"], "INVALID_INPUT", "{v}");

    // unknown request: not found, with the code
    let v = gql(&s, &key, r#"{ requestDetail(id: "nope") }"#, json!({})).await;
    assert_eq!(v["errors"][0]["extensions"]["code"], "NOT_FOUND", "{v}");

    // detail shows what could not be read
    let d = s
        .svc
        .save_draft(binone::service::SaveDraft {
            title: "t".into(),
            project: "p".into(),
            kind: "task".into(),
            protocol: Some("x".into()),
            ..Default::default()
        })
        .unwrap();
    // the detail reads the request from its requirement (D4); its body is
    // read by its change, which openspec-mcp has
    {
        let mut st = mock.state.lock().unwrap();
        st.changes.push(("c".into(), "spec-driven".into()));
        st.put_requirement("p", d.id.as_str(), "t", "draft", Some("c"), "");
    }
    let v = gql(
        &s,
        &key,
        "query($i:String!){ requestDetail(id:$i) }",
        json!({"i": d.id.as_str()}),
    )
    .await;
    let missing = v["data"]["requestDetail"]["missing_sources"]
        .as_array()
        .unwrap();
    // bantou cannot be read; openspec-mcp has no history and is not listed
    assert!(missing.iter().any(|m| m["service"] == "bantou"), "{v}");
    assert!(!missing.iter().any(|m| m["service"] == "open_spec"), "{v}");
    let v = gql(
        &s,
        &key,
        r#"query($i:String!){ artifact(requestId:$i, artifactRef:"p") }"#,
        json!({"i": d.id.as_str()}),
    )
    .await;
    assert_eq!(v["errors"][0]["extensions"]["code"], "INVALID_INPUT", "{v}");
    let v = gql(
        &s,
        &key,
        r#"mutation($i:String!){ answerQuestion(requestId:$i, questionId:"q", choice:"a") }"#,
        json!({"i": d.id.as_str()}),
    )
    .await;
    assert_eq!(v["errors"][0]["extensions"]["code"], "NOT_FOUND", "{v}");
}

#[tokio::test]
async fn approval_through_both_entries_gives_the_same_result() {
    let s = start().await;
    let key = get_key(&s).await;
    let d = s
        .svc
        .save_draft(binone::service::SaveDraft {
            title: "t".into(),
            project: "p".into(),
            kind: "task".into(),
            protocol: Some("x".into()),
            ..Default::default()
        })
        .unwrap();
    let id = d.id.as_str().to_string();
    // nothing is waiting: both entries refuse the same way
    let v = gql(
        &s,
        &key,
        "mutation($i:String!){ decideApproval(requestId:$i, proposalRef:\"p\", proposalVersion:1, decision:{type:\"approve\"}) }",
        json!({"i": id}),
    )
    .await;
    let g = v["errors"][0]["extensions"]["code"]
        .as_str()
        .unwrap()
        .to_lowercase();
    let mut m = Mcp::open(&s, &key).await;
    let (err, e) = m
        .call(
            "decide_approval",
            json!({"request_id": id, "proposal_ref":"p","proposal_version":1,"decision":"approve"}),
        )
        .await;
    assert!(err);
    assert_eq!(e["error"]["code"], g.as_str(), "{v} / {e}");
    let (err, e) = m
        .call(
            "decide_approval",
            json!({"request_id": id, "proposal_ref":"p","proposal_version":1,"decision":"maybe"}),
        )
        .await;
    assert!(err);
    assert_eq!(e["error"]["code"], "invalid_input");
}

/// The key never shows up in logs, nor in any response except `/key`'s.
#[tokio::test]
async fn key_never_appears_in_logs_responses_or_storage() {
    let s = start().await;
    let key = get_key(&s).await;
    let c = reqwest::Client::new();
    let mut bodies = Vec::new();
    for q in [
        "{ serverInfo { version } }",
        "{ settings }",
        "{ agentMcpConfig }",
        "{ nonexistent }",
    ] {
        let r = c
            .post(format!("{}/graphql", s.base))
            .bearer_auth(&key)
            .json(&json!({ "query": q }))
            .send()
            .await
            .unwrap();
        bodies.push(r.text().await.unwrap());
    }
    // MCP traffic with the key, success and error
    let mut m = Mcp::open(&s, &key).await;
    bodies.push(m.call("list_projects", json!({})).await.1.to_string());
    bodies.push(
        m.call("get_request", json!({"id": "nope"}))
            .await
            .1
            .to_string(),
    );
    // 401 with no key / a wrong key, on both entries
    for url in ["graphql", "mcp"] {
        for auth in [None, Some("bk_wrong_value_123")] {
            let mut rb = c
                .post(format!("{}/{url}", s.base))
                .header("accept", "application/json, text/event-stream");
            if let Some(a) = auth {
                rb = rb.bearer_auth(a);
            }
            let r = rb
                .json(&json!({"query":"{ serverInfo { version } }"}))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 401);
            let t = r.text().await.unwrap();
            assert!(!t.contains("bk_wrong_value_123"));
            bodies.push(t);
        }
    }
    for b in &bodies {
        assert!(!b.contains(&key), "key in response body: {b}");
    }
    let apikey = binone::keys::ApiKey::from_presented(key.clone());
    let logs = String::from_utf8(log_buf().0.lock().unwrap().clone()).unwrap();
    assert!(!logs.contains(&key), "key in logs");
    assert!(!logs.contains(apikey.hash().as_str()), "key hash in logs");
    assert!(s.svc.verify_key(&apikey).unwrap());
}

/// openspec-mcp remote: every unsupported operation of the boundary is refused
/// with a distinguishable error without touching the network. openspec-mcp has
/// no history, so `get_request` neither asks for it nor lists a row whose
/// reason is an unsupported operation.
#[tokio::test]
async fn openspec_remote_binding_refuses_unsupported_operations_visibly() {
    // nothing listens here: if the unsupported operations touched the network they would fail differently
    let remote = Arc::new(OpenSpecRemote::new(RemoteConfig::new(
        "http://127.0.0.1:1/mcp",
    )));
    let mut b = Boundaries::unconnected();
    b.openspec = remote.clone();
    let s = start_with(&[], b).await;
    let key = get_key(&s).await;
    let d = s
        .svc
        .save_draft(binone::service::SaveDraft {
            title: "t".into(),
            project: "p".into(),
            kind: "task".into(),
            protocol: Some("x".into()),
            ..Default::default()
        })
        .unwrap();
    let v = gql(
        &s,
        &key,
        "query($i:String!){ requestDetail(id:$i) }",
        json!({"i": d.id.as_str()}),
    )
    .await;
    assert!(
        !v["data"]["requestDetail"]["missing_sources"]
            .as_array()
            .unwrap_or_else(|| panic!("{v}"))
            .iter()
            .any(|m| m["detail"]
                .as_str()
                .is_some_and(|d| d.contains("unsupported_by_openspec_mcp"))),
        "{v}"
    );
    assert!(v["data"]["requestDetail"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .all(|h| h["source"] != "openspec"));

    let v = gql(
        &s,
        &key,
        r#"mutation($i:String!){ registerConversation(requestId:$i, conversationId:"c1") }"#,
        json!({"i": d.id.as_str()}),
    )
    .await;
    assert_eq!(
        v["errors"][0]["extensions"]["code"], "EXTERNAL_UNAVAILABLE",
        "{v}"
    );
    assert!(v["errors"][0]["message"]
        .as_str()
        .unwrap()
        .contains("unsupported_by_openspec_mcp"));
}

#[test]
fn config_without_openspec_endpoint_stays_unconnected() {
    assert!(binone::openspec::from_config(&Config::default()).is_none());
    let mut c = Config::default();
    c.openspec.endpoint = Some("http://localhost:1/mcp".into());
    assert!(binone::openspec::from_config(&c).is_some());
}

#[tokio::test]
async fn mcp_without_a_valid_key_changes_no_state() {
    let s = start().await;
    let c = reqwest::Client::new();
    let url = format!("{}/mcp", s.base);
    let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"save_draft","arguments":{"title":"sneaky","project":"p"}}});
    for key in [None, Some("bk_nope")] {
        let mut r = c
            .post(&url)
            .header("accept", "application/json, text/event-stream")
            .json(&call);
        if let Some(k) = key {
            r = r.bearer_auth(k);
        }
        assert_eq!(r.send().await.unwrap().status(), 401);
    }
    assert!(s
        .svc
        .list_requests(&binone::service::ListFilter::default())
        .unwrap()
        .is_empty());
    assert!(s.svc.list_projects().unwrap().is_empty());
}

#[path = "common/mock_openspec.rs"]
mod mock_openspec;

#[path = "common/frontmatter.rs"]
mod frontmatter_data;

/// A mock openspec-mcp of the newer form on a real port, in its own runtime
/// (dropped with it).
struct MockServer {
    url: String,
    state: Arc<Mutex<mock_openspec::StateV2>>,
    rt: Option<tokio::runtime::Runtime>,
}

impl MockServer {
    fn start() -> MockServer {
        use mock_openspec::{MockV2, Received};
        use rmcp::transport::streamable_http_server::{
            session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(Mutex::new(mock_openspec::StateV2::default()));
        let st = state.clone();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let router = axum::Router::new().nest_service(
                "/mcp",
                StreamableHttpService::<MockV2, LocalSessionManager>::new(
                    move || Ok(MockV2::with_state(st.clone(), Received::default())),
                    Default::default(),
                    StreamableHttpServerConfig::default(),
                ),
            );
            axum::serve(listener, router).await.unwrap();
        });
        MockServer {
            url: format!("http://127.0.0.1:{port}/mcp"),
            state,
            rt: Some(rt),
        }
    }

    /// `(status calls, show calls)` received so far.
    fn calls(&self) -> (usize, usize) {
        let st = self.state.lock().unwrap();
        (st.status_stores.len(), st.shows.len())
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

/// A server whose openspec-mcp boundary is the mock; its requests are kept
/// in SQLite (the requirement boundary stays unconnected).
async fn start_against(m: &MockServer) -> Server {
    let mut rc = RemoteConfig::new(m.url.clone());
    rc.call_timeout = std::time::Duration::from_millis(1_500);
    let remote = Arc::new(OpenSpecRemote::new(rc));
    let mut b = Boundaries::unconnected();
    b.openspec = remote.clone();
    b.requirements = remote;
    start_with(&[], b).await
}

/// A request of project `alpha` with the change `change`, kept as a
/// requirement of the store `alpha` in the mock (saved first in SQLite, which
/// registers the project `alpha`, so that store is read).
fn requirement_in_change(s: &Server, m: &MockServer, change: &str) -> String {
    let id = request_in_change(s, change);
    m.state.lock().unwrap().put_requirement(
        "alpha",
        &id,
        &format!("about {change}"),
        "draft",
        Some(change),
        "---\nproject: alpha\nkind: task\n---\nb",
    );
    id
}

/// A request of project `alpha` with the change `change` (kept in SQLite).
fn request_in_change(s: &Server, change: &str) -> String {
    s.svc
        .save_draft(binone::service::SaveDraft {
            title: format!("about {change}"),
            project: "alpha".into(),
            kind: "task".into(),
            body: "b".into(),
            change_ref: Some(change.into()),
            ..Default::default()
        })
        .unwrap()
        .id
        .as_str()
        .to_string()
}

fn artifact_rows(detail: &Value) -> Vec<Value> {
    detail["missing_sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["item"] == "artifact")
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn both_detail_entries_give_the_same_artifacts_and_rows() {
    let m = MockServer::start();
    {
        let mut st = m.state.lock().unwrap();
        st.changes.push(("add-auth".into(), "spec-driven".into()));
        st.docs.push(mock_openspec::Doc {
            id: "doc-1".into(),
            store: "alpha".into(),
            artifact: "proposal".into(),
            change: "add-auth".into(),
            capability: None,
            body: format!("{}## Why\n", frontmatter_data::approved_on("2026-12-01")),
            updated_at: 1,
        });
    }
    let s = start_against(&m).await;
    let key = get_key(&s).await;
    let mut mcp = Mcp::open(&s, &key).await;
    let approved = requirement_in_change(&s, &m, "add-auth");
    // a change openspec-mcp does not have: status refuses it
    let refused = requirement_in_change(&s, &m, "no-such-change");

    for id in [&approved, &refused] {
        let v = gql(
            &s,
            &key,
            "query($i:String!){ requestDetail(id:$i) }",
            json!({"i": id}),
        )
        .await;
        let g = &v["data"]["requestDetail"];
        let (err, d) = mcp.call("get_request", json!({"id": id})).await;
        assert!(!err, "{d}");
        assert_eq!(g["artifacts"], d["artifacts"], "{id}");
        assert_eq!(artifact_rows(g), artifact_rows(&d), "{id}");
    }
    let (_, d) = mcp.call("get_request", json!({"id": approved})).await;
    assert_eq!(
        d["artifacts"],
        json!([{"name": "proposal", "status": "done", "present": true,
            "approval": {"state": "approved", "approved_at": "2026-12-01"}}])
    );
    assert!(artifact_rows(&d).is_empty());
    let (_, d) = mcp.call("get_request", json!({"id": refused})).await;
    assert_eq!(d["artifacts"], json!([]));
    let rows = artifact_rows(&d);
    assert_eq!(rows.len(), 1, "{d}");
    assert_eq!(rows[0]["artifact"], "proposal");
    assert_eq!(rows[0]["reason"], "unreadable");
}

#[tokio::test(flavor = "multi_thread")]
async fn other_entries_ask_neither_status_nor_show() {
    let m = MockServer::start();
    m.state
        .lock()
        .unwrap()
        .changes
        .push(("add-auth".into(), "spec-driven".into()));
    let s = start_against(&m).await;
    let key = get_key(&s).await;
    let id = request_in_change(&s, "add-auth");
    let v = gql(
        &s,
        &key,
        "query($i:String!){ request(id:$i) { id title } }",
        json!({"i": id}),
    )
    .await;
    // a request only in binone's database is not a requirement (D4)
    assert_eq!(v["errors"][0]["extensions"]["code"], "NOT_FOUND", "{v}");
    // nor is it in the list: the list is the requirements (specs, D3)
    let v = gql(&s, &key, "{ requests { id } }", json!({})).await;
    assert_eq!(v["data"]["requests"], json!([]), "{v}");
    let v = gql(
        &s,
        &key,
        r#"mutation($i:SaveDraftInput!){ saveDraft(input:$i) { id } }"#,
        json!({"i": {"title": "new", "project": "alpha", "kind": "task",
            "body": "b", "change": "add-auth"}}),
    )
    .await;
    // saving a draft asks neither status nor show either
    assert!(v["data"]["saveDraft"]["id"].is_string(), "{v}");
    assert_eq!(m.calls(), (0, 0));
    // the detail does ask, for a request kept as a requirement
    let id = requirement_in_change(&s, &m, "add-auth");
    let before = m.calls();
    gql(
        &s,
        &key,
        "query($i:String!){ requestDetail(id:$i) }",
        json!({"i": id}),
    )
    .await;
    assert_eq!(m.calls().0, before.0 + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn both_content_entries_give_the_text_after_the_frontmatter_without_a_version() {
    let m = MockServer::start();
    {
        let mut st = m.state.lock().unwrap();
        st.changes.push(("add-auth".into(), "spec-driven".into()));
        st.docs.push(mock_openspec::Doc {
            id: "doc-1".into(),
            store: "alpha".into(),
            artifact: "proposal".into(),
            change: "add-auth".into(),
            capability: None,
            body: format!(
                "{}## Why\n\nbecause\n",
                frontmatter_data::approved_on("2026-12-01")
            ),
            updated_at: 1,
        });
    }
    let s = start_against(&m).await;
    let key = get_key(&s).await;
    let mut mcp = Mcp::open(&s, &key).await;
    let id = requirement_in_change(&s, &m, "add-auth");
    let v = gql(
        &s,
        &key,
        r#"query($i:String!){ artifact(requestId:$i, artifactRef:"proposal") }"#,
        json!({"i": id}),
    )
    .await;
    let g = &v["data"]["artifact"];
    let (err, d) = mcp
        .call(
            "get_artifact",
            json!({"request_id": id, "artifact_ref": "proposal"}),
        )
        .await;
    assert!(!err, "{d}");
    assert_eq!(g["content"], "## Why\n\nbecause\n", "{v}");
    assert_eq!(g["content"], d["content"], "{d}");
    for a in [g, &d] {
        assert!(a.get("version").is_none(), "{a}");
    }
}

/// Without an openspec-mcp endpoint the detail of a request (GraphQL
/// `requestDetail`, MCP `get_request`) does not fail: it gives the steps
/// binone keeps, the rows of the title, status and change and of the body,
/// and null for the lane and for the request's title, change, version and
/// body, never empty values. GraphQL `request` fails with not_connected.
#[tokio::test]
async fn without_an_endpoint_the_detail_gives_steps_and_nulls_and_the_edit_read_fails() {
    let s = start().await;
    let key = get_key(&s).await;
    let d = s
        .svc
        .save_draft(binone::service::SaveDraft {
            title: "t".into(),
            project: "p".into(),
            kind: "task".into(),
            protocol: Some("spec-driven".into()),
            tags: vec!["x".into()],
            body: "# b".into(),
            change_ref: Some("c1".into()),
            ..Default::default()
        })
        .unwrap();
    let t = s.svc.submit_request(&d.id, d.version).unwrap();
    s.svc
        .store()
        .replace_steps(
            &t.id,
            &[binone::model::Step {
                request_id: t.id.clone(),
                key: "write".into(),
                position: 0,
                artifact: None,
                completion: None,
                status: binone::model::StepStatus::Active,
            }],
        )
        .unwrap();
    let id = t.id.as_str().to_string();
    let check = |g: &Value| {
        assert_eq!(g["steps"][0]["key"], "write", "{g}");
        assert!(g["lane"].is_null(), "{g}");
        for k in [
            "title",
            "change_ref",
            "version",
            "lane",
            "body",
            "project",
            "kind",
            "tags",
            "protocol",
        ] {
            assert!(g["request"][k].is_null(), "{k}: {g}");
        }
        let rows = g["missing_sources"].as_array().unwrap();
        for item in ["title, steps, change", "body"] {
            let row = rows
                .iter()
                .find(|r| r["item"] == item)
                .unwrap_or_else(|| panic!("no row of {item}: {g}"));
            assert_eq!(row["service"], "open_spec", "{g}");
            assert!(
                row["detail"].as_str().unwrap().contains("not_connected"),
                "{g}"
            );
        }
    };
    let v = gql(
        &s,
        &key,
        "query($i:String!){ requestDetail(id:$i) }",
        json!({"i": id}),
    )
    .await;
    assert!(v["errors"].is_null(), "{v}");
    check(&v["data"]["requestDetail"]);
    let mut m = Mcp::open(&s, &key).await;
    let (err, g) = m.call("get_request", json!({"id": id})).await;
    assert!(!err, "{g}");
    check(&g);
    let v = gql(
        &s,
        &key,
        "query($i:String!){ request(id:$i){ id title } }",
        json!({"i": id}),
    )
    .await;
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
}
