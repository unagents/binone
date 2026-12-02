//! A draft saved without openspec-mcp keeps every field the caller did not
//! send (title, body and the managed fields), through GraphQL and MCP.

use binone::boundary::Boundaries;
use binone::config::Config;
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

const SAVE: &str = "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id version title body project kind tags protocol change } }";

/// A request kept in binone's SQLite, made directly in the service.
fn seed(s: &Server) -> binone::model::Request {
    s.svc
        .save_draft(binone::service::SaveDraft {
            title: "T".into(),
            body: "BODY".into(),
            project: "p".into(),
            kind: "task".into(),
            tags: vec!["a".into()],
            protocol: Some("spec-driven".into()),
            change_ref: Some("c1".into()),
            ..Default::default()
        })
        .unwrap()
}

/// The stored row is still the seeded one, and no row was added.
fn unchanged(s: &Server, d: &binone::model::Request) {
    let all = s.svc.store().all_requests().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].version, d.version);
    assert_eq!((all[0].title.as_str(), all[0].body.as_str()), ("T", "BODY"));
    assert_eq!(all[0].tags, vec!["a".to_string()]);
}

/// Without an openspec-mcp endpoint, `saveDraft` saves nothing: a new draft
/// and an edit of an existing row both fail with "not connected".
#[tokio::test]
async fn graphql_omitted_fields_stay_as_saved_without_openspec() {
    let s = start().await;
    let key = get_key(&s).await;
    let d = seed(&s);
    for i in [
        json!({"title":"T2","body":"BODY","project":"p","kind":"task","tags":["a"],"protocol":"spec-driven","change":"c1"}),
        json!({"id":d.id.as_str(),"version":d.version.0,"tags":["a","b"]}),
        json!({"id":d.id.as_str(),"version":d.version.0,"title":"","body":"","tags":[],"protocol":"","change":""}),
    ] {
        let v = gql(&s, &key, SAVE, json!({ "i": i })).await;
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
    unchanged(&s, &d);
}

/// The same through MCP `save_draft`.
#[tokio::test]
async fn mcp_omitted_fields_stay_as_saved_without_openspec() {
    let s = start().await;
    let key = get_key(&s).await;
    let d = seed(&s);
    let mut m = Mcp::open(&s, &key).await;
    for a in [
        json!({"title":"T2","body":"BODY","project":"p","kind":"task","tags":["a"],"protocol":"spec-driven","change":"c1"}),
        json!({"id":d.id.as_str(),"version":d.version.0,"tags":["a","b"]}),
        json!({"id":d.id.as_str(),"version":d.version.0,"title":"","body":""}),
    ] {
        let (err, e) = m.call("save_draft", a).await;
        assert!(err, "{e}");
        assert_eq!(e["error"]["code"], "external_unavailable", "{e}");
        assert!(
            e["error"]["message"]
                .as_str()
                .unwrap()
                .contains("not_connected"),
            "{e}"
        );
    }
    unchanged(&s, &d);
}
