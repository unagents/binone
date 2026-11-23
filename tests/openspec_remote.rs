//! The openspec-mcp boundary against a small MCP server on a real TCP port
//! (in-process, in its own runtime so it can be stopped and brought back on
//! the same port).

use binone::boundary::{Boundaries, OpenSpecClient};
use binone::config::Config;
use binone::error::{CoreError, ErrorKind, ExternalService, UnavailableReason};
use binone::model::RequestId;
use binone::openspec::{
    parse_change_list, parse_change_status, OpenSpecRemote, OpenspecError, RemoteConfig, ToolCheck,
    ToolOutput, UNSUPPORTED_OPERATIONS,
};
use binone::service::{SaveDraft, Service};
use binone::store::Store;
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
struct CallArgs {
    store: String,
    args: Option<Vec<String>>,
}

/// Requests the mock has received (`tool:first-arg`), with a signal for each new one.
#[derive(Clone, Default)]
struct Received(Arc<(Mutex<Vec<String>>, tokio::sync::Notify)>);

impl Received {
    fn push(&self, tool: &str, args: &Option<Vec<String>>) {
        let first = args.as_ref().and_then(|a| a.first()).cloned();
        let tag = format!("{tool}:{}", first.unwrap_or_default());
        self.0 .0.lock().unwrap().push(tag);
        self.0 .1.notify_waiters();
    }

    fn has(&self, tag: &str) -> bool {
        self.0 .0.lock().unwrap().iter().any(|t| t == tag)
    }

    /// Returns once the mock has received `tag` (bounded; panics if it never does).
    async fn wait_for(&self, tag: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let notified = self.0 .1.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if self.has(tag) {
                    return;
                }
                notified.await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("mock never received {tag}"));
    }
}

#[derive(Clone)]
#[allow(dead_code)] // read by #[tool_handler]
struct Mock {
    changes: Arc<Mutex<Vec<String>>>,
    received: Received,
    tool_router: ToolRouter<Self>,
}

#[tool_router]
impl Mock {
    #[tool(description = "list changes")]
    async fn list(&self, Parameters(a): Parameters<CallArgs>) -> String {
        self.received.push("list", &a.args);
        if a.args.as_ref().and_then(|v| v.first()).map(String::as_str) == Some("hang") {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        format!(
            "store={} changes={}",
            a.store,
            self.changes.lock().unwrap().join(",")
        )
    }

    #[allow(clippy::wrong_self_convention, clippy::new_ret_no_self)] // the tool is named `new`
    #[tool(description = "new change")]
    async fn new(&self, Parameters(a): Parameters<CallArgs>) -> Result<String, String> {
        self.received.push("new", &a.args);
        let name = a
            .args
            .unwrap_or_default()
            .into_iter()
            .next()
            .ok_or("change name required")?;
        if name == "hang" {
            // request received, never answered
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let mut c = self.changes.lock().unwrap();
        if c.contains(&name) {
            return Err(format!("change '{name}' already exists"));
        }
        c.push(name.clone());
        Ok(format!("created {name}"))
    }

    #[tool(description = "status")]
    async fn status(&self, Parameters(a): Parameters<CallArgs>) -> String {
        self.received.push("status", &a.args);
        let args = a.args.unwrap_or_default();
        if args.first().map(String::as_str) == Some("hang") {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        format!("status args={args:?}")
    }
}

#[tool_handler]
impl ServerHandler for Mock {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

/// The mock server: its own runtime thread; dropping the runtime closes the
/// listener and every connection (a server that went away).
struct Server {
    port: u16,
    rt: Option<tokio::runtime::Runtime>,
    /// Request headers seen, as `name: value` lines.
    seen: Arc<Mutex<Vec<String>>>,
    /// TCP connections accepted so far.
    accepted: Arc<std::sync::atomic::AtomicUsize>,
    /// Requests received by the tools.
    received: Received,
}

impl Server {
    fn start(port: u16) -> Server {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a2 = accepted.clone();
        let received = Received::default();
        let rc = received.clone();
        // a stopped server's listener is released asynchronously: bounded retry on the same port
        let mut tries = 0;
        let listener = loop {
            match std::net::TcpListener::bind(("127.0.0.1", port)) {
                Ok(l) => break l,
                Err(e) if tries < 50 => {
                    tries += 1;
                    let _ = e;
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => panic!("bind {port}: {e}"),
            }
        };
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            use axum::serve::ListenerExt;
            let listener = tokio::net::TcpListener::from_std(listener)
                .unwrap()
                .tap_io(move |_| {
                    a2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                });
            let changes = Arc::new(Mutex::new(Vec::new()));
            let service: StreamableHttpService<Mock, LocalSessionManager> =
                StreamableHttpService::new(
                    move || {
                        Ok(Mock {
                            changes: changes.clone(),
                            received: rc.clone(),
                            tool_router: Mock::tool_router(),
                        })
                    },
                    Default::default(),
                    StreamableHttpServerConfig::default(),
                );
            let router =
                axum::Router::new()
                    .nest_service("/mcp", service)
                    .layer(axum::middleware::from_fn(
                        move |req: axum::extract::Request, next: axum::middleware::Next| {
                            let s = s2.clone();
                            async move {
                                for (k, v) in req.headers() {
                                    s.lock().unwrap().push(format!(
                                        "{}: {}",
                                        k,
                                        v.to_str().unwrap_or("")
                                    ));
                                }
                                next.run(req).await
                            }
                        },
                    ));
            axum::serve(listener, router).await.unwrap();
        });
        Server {
            port,
            rt: Some(rt),
            seen,
            accepted,
            received,
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    fn stop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn headers(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn cfg(url: &str) -> RemoteConfig {
    let mut c = RemoteConfig::new(url);
    c.connect_timeout = Duration::from_secs(3);
    c.call_timeout = Duration::from_secs(3);
    c
}

fn text(r: Result<ToolOutput, OpenspecError>) -> String {
    r.unwrap_or_else(|e| panic!("{e}")).text
}

fn assert_unavailable(e: CoreError) {
    match e {
        CoreError::ExternalUnavailable {
            service: ExternalService::OpenSpec,
            reason: UnavailableReason::ConnectionFailed,
            ..
        } => {}
        other => panic!("expected external unavailable (connection failed), got {other:?}"),
    }
}

/// Tests that connect to a port nobody listens on, and the test that counts
/// connections on a port it gave up, hold this so one cannot hit the other's port.
static PORT_USE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A port nobody listens on.
fn dead_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_new_status_go_through_the_endpoint() {
    let srv = Server::start(0);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    assert_eq!(text(r.list(&[]).await), "store=default changes=");
    assert_eq!(text(r.new_change(&["c1"]).await), "created c1");
    assert_eq!(text(r.list(&[]).await), "store=default changes=c1");
    assert!(text(r.status_of(&["c1"]).await).contains("c1"));
    // the tool's own failure is told apart from "unavailable"
    match r.new_change(&["c1"]).await {
        Err(OpenspecError::ToolFailed(m)) => assert!(m.contains("already exists"), "{m}"),
        other => panic!("{other:?}"),
    }
    // no header is sent unless a hook adds one: only standard HTTP / MCP transport headers appear
    const STANDARD: [&str; 11] = [
        "host",
        "accept",
        "accept-encoding",
        "content-type",
        "content-length",
        "user-agent",
        "connection",
        "transfer-encoding",
        "mcp-session-id",
        "mcp-protocol-version",
        "last-event-id",
    ];
    let seen = srv.headers();
    assert!(!seen.is_empty());
    for h in &seen {
        let name = h.split(':').next().unwrap();
        assert!(STANDARD.contains(&name), "unexpected header: {h}");
    }
}

#[test]
fn b_no_endpoint_means_not_connected() {
    let config = Config::default();
    assert!(binone::openspec::from_config(&config).is_none());
    // the boundary that is then used reports "not connected"
    let e = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(
            Boundaries::unconnected()
                .openspec
                .get_conversation(&RequestId::generate()),
        )
        .unwrap_err();
    assert!(matches!(
        e,
        CoreError::ExternalUnavailable {
            reason: UnavailableReason::NotConnected,
            ..
        }
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn c_unreachable_or_dropped_is_unavailable_and_binone_keeps_working() {
    let _ports = PORT_USE.lock().await;
    // unreachable from the start
    let remote = Arc::new(OpenSpecRemote::new(cfg(&format!(
        "http://127.0.0.1:{}/mcp",
        dead_port()
    ))));
    let e: CoreError = remote.list(&[]).await.unwrap_err().into();
    assert_unavailable(e);

    // the service runs with that boundary: drafts are saved, the missing source is shown
    let mut b = Boundaries::unconnected();
    b.openspec = remote.clone();
    let svc = Service::new(
        Arc::new(Store::open_in_memory().unwrap()),
        Arc::new(Config::default()),
        b,
    )
    .unwrap();
    let d = svc
        .save_draft(SaveDraft {
            title: "t".into(),
            project: "p".into(),
            kind: "task".into(),
            ..Default::default()
        })
        .unwrap();
    let detail = svc.get_request(&d.id).await.unwrap();
    assert!(!detail.missing_sources.is_empty());

    // dropped while a call is waiting for its answer
    let mut srv = Server::start(0);
    let live = Arc::new(OpenSpecRemote::new(cfg(&srv.url())));
    assert!(text(live.list(&[]).await).starts_with("store="));
    let l2 = live.clone();
    let pending = tokio::spawn(async move { l2.status_of(&["hang"]).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    srv.stop();
    let started = Instant::now();
    let e: CoreError = pending.await.unwrap().unwrap_err().into();
    assert_unavailable(e);
    assert!(started.elapsed() < Duration::from_secs(10));
    // and a draft is still saved afterwards
    svc.save_draft(SaveDraft {
        title: "t2".into(),
        project: "p".into(),
        kind: "task".into(),
        ..Default::default()
    })
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn d_next_call_reconnects_when_the_server_is_back() {
    let _ports = PORT_USE.lock().await;
    let mut srv = Server::start(0);
    let port = srv.port;
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    assert!(text(r.list(&[]).await).starts_with("store="));
    srv.stop();
    let e: CoreError = r.list(&[]).await.unwrap_err().into();
    assert_unavailable(e);
    // still down: still unavailable (no background retry in between)
    let e: CoreError = r.list(&[]).await.unwrap_err().into();
    assert_unavailable(e);
    // nothing connects in the background while no call is made
    let srv_for_count = Server::start(port);
    let before = srv_for_count.accepted();
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(
        srv_for_count.accepted(),
        before,
        "background connection attempts"
    );
    drop(srv_for_count);
    // back on the same port: the very next call works
    let _srv2 = Server::start(port);
    assert!(text(r.list(&[]).await).starts_with("store="));
}

#[tokio::test(flavor = "multi_thread")]
async fn e_no_answer_is_a_timeout_and_the_next_call_works() {
    let srv = Server::start(0);
    let mut c = cfg(&srv.url());
    c.call_timeout = Duration::from_millis(500);
    let r = OpenSpecRemote::new(c);
    let started = Instant::now();
    match r.status_of(&["hang"]).await {
        Err(OpenspecError::Timeout { tool, .. }) => assert_eq!(tool, "status"),
        other => panic!("{other:?}"),
    }
    assert!(started.elapsed() < Duration::from_secs(5));
    let e: CoreError = OpenspecError::Timeout {
        tool: "status",
        limit: Duration::from_millis(500),
    }
    .into();
    assert_unavailable(e);
    // a lost answer of `new` is "outcome unknown", not "not done"
    let e: CoreError = OpenspecError::Timeout {
        tool: "new",
        limit: Duration::from_millis(500),
    }
    .into();
    assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
    assert!(text(r.list(&[]).await).starts_with("store="));
}

/// `new` whose request was received and whose answer never comes because the
/// connection is cut: the outcome is unknown, not "unavailable".
#[tokio::test(flavor = "multi_thread")]
async fn e3_new_cut_after_the_request_is_outcome_unknown() {
    let mut srv = Server::start(0);
    let r = Arc::new(OpenSpecRemote::new(cfg(&srv.url())));
    assert!(text(r.list(&[]).await).starts_with("store="));
    let r2 = r.clone();
    let pending = tokio::spawn(async move { r2.new_change(&["hang"]).await });
    srv.received.wait_for("new:hang").await; // the request has reached the server
    srv.stop();
    let started = Instant::now();
    let err = pending.await.unwrap().unwrap_err();
    // seen as a lost connection, or as the time limit when the dead socket is not noticed first
    assert!(
        matches!(
            err,
            OpenspecError::ConnectionLost { tool: "new", .. }
                | OpenspecError::Timeout { tool: "new", .. }
        ),
        "{err:?}"
    );
    assert_eq!(err.kind(), "external_outcome_unknown");
    let e: CoreError = err.into();
    assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
    assert!(matches!(
        e,
        CoreError::ExternalOutcomeUnknown {
            service: ExternalService::OpenSpec,
            ..
        }
    ));
    assert!(started.elapsed() < Duration::from_secs(10));
}

/// `new` that gets no answer within the time limit: outcome unknown too.
#[tokio::test(flavor = "multi_thread")]
async fn e4_new_without_answer_in_time_is_outcome_unknown() {
    let srv = Server::start(0);
    let mut c = cfg(&srv.url());
    c.call_timeout = Duration::from_millis(500);
    let r = OpenSpecRemote::new(c);
    let err = r.new_change(&["hang"]).await.unwrap_err();
    assert!(
        srv.received.has("new:hang"),
        "the request reached the server"
    );
    assert!(matches!(err, OpenspecError::Timeout { tool: "new", .. }));
    assert_eq!(err.kind(), "external_outcome_unknown");
    let e: CoreError = err.into();
    assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
}

/// `new` that cannot reach the endpoint: nothing was sent, so "unavailable".
#[tokio::test(flavor = "multi_thread")]
async fn e5_new_that_cannot_connect_is_unavailable() {
    let _ports = PORT_USE.lock().await;
    let r = OpenSpecRemote::new(cfg(&format!("http://127.0.0.1:{}/mcp", dead_port())));
    let e: CoreError = r.new_change(&["c1"]).await.unwrap_err().into();
    assert_unavailable(e);
    // a connection that died while idle: whether the request left before failing cannot be
    // told, so for `new` it counts as "after sending" (outcome unknown); a read stays unavailable
    let mut srv = Server::start(0);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    assert!(text(r.list(&[]).await).starts_with("store="));
    srv.stop();
    let e: CoreError = r.new_change(&["c2"]).await.unwrap_err().into();
    assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
}

/// `list` and `status` only read: a cut connection stays "unavailable".
#[tokio::test(flavor = "multi_thread")]
async fn e6_list_and_status_cut_are_unavailable() {
    let mut srv = Server::start(0);
    let r = Arc::new(OpenSpecRemote::new(cfg(&srv.url())));
    assert!(text(r.list(&[]).await).starts_with("store="));
    let r2 = r.clone();
    let pending = tokio::spawn(async move { r2.status_of(&["hang"]).await });
    srv.received.wait_for("status:hang").await;
    srv.stop();
    let err = pending.await.unwrap().unwrap_err();
    // seen as a lost connection, or as the time limit when the dead socket is not noticed first
    assert!(
        matches!(
            err,
            OpenspecError::ConnectionLost { tool: "status", .. }
                | OpenspecError::Timeout { tool: "status", .. }
        ),
        "{err:?}"
    );
    assert_eq!(err.kind(), "external_unavailable");
    assert_unavailable(err.into());
    // list on the dead endpoint
    assert_unavailable(r.list(&[]).await.unwrap_err().into());
    // list that loses its connection while waiting for the answer
    let mut srv2 = Server::start(0);
    let r3 = Arc::new(OpenSpecRemote::new(cfg(&srv2.url())));
    assert!(text(r3.list(&[]).await).starts_with("store="));
    let r4 = r3.clone();
    let pending = tokio::spawn(async move { r4.list(&["hang"]).await });
    srv2.received.wait_for("list:hang").await;
    srv2.stop();
    let err = pending.await.unwrap().unwrap_err();
    assert_eq!(err.kind(), "external_unavailable");
    assert_unavailable(err.into());
}

#[tokio::test(flavor = "multi_thread")]
async fn e2_connect_timeout_when_nothing_answers_the_handshake() {
    // accepts the TCP connection and never answers
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", l.local_addr().unwrap());
    tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            if let Ok((s, _)) = l.accept().await {
                held.push(s);
            }
        }
    });
    let mut c = cfg(&url);
    c.connect_timeout = Duration::from_millis(500);
    let r = OpenSpecRemote::new(c);
    let started = Instant::now();
    let e: CoreError = r.list(&[]).await.unwrap_err().into();
    assert_unavailable(e);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn f_unsupported_operations_are_told_apart() {
    // no network is needed for them: nothing listens here
    let r = OpenSpecRemote::new(cfg("http://127.0.0.1:1/mcp"));
    let rid = RequestId::generate();
    let errs = vec![
        r.get_artifact(&rid, "proposal").await.unwrap_err(),
        r.history(&rid).await.unwrap_err(),
        r.register_conversation(&rid, "c").await.unwrap_err(),
        r.get_conversation(&rid).await.unwrap_err(),
    ];
    for e in errs {
        match e {
            CoreError::ExternalUnavailable {
                service: ExternalService::OpenSpec,
                reason: UnavailableReason::Refused,
                detail,
            } => assert!(
                detail.starts_with("unsupported_by_openspec_mcp"),
                "{detail}"
            ),
            other => panic!("{other:?}"),
        }
    }
    // all 8 operations map to a distinguishable error with a stated gap
    assert_eq!(UNSUPPORTED_OPERATIONS.len(), 8);
    let mut names = std::collections::HashSet::new();
    for op in UNSUPPORTED_OPERATIONS {
        let e = OpenspecError::Unsupported(op);
        assert_eq!(e.kind(), "unsupported_by_openspec_mcp");
        assert!(e.to_string().contains(op.missing()));
        let c: CoreError = e.into();
        assert_eq!(c.kind(), ErrorKind::ExternalUnavailable);
        names.insert(op.name());
    }
    assert_eq!(names.len(), 8);
}

#[tokio::test(flavor = "multi_thread")]
async fn g_header_added_by_the_hook_is_sent() {
    let srv = Server::start(0);
    let r = OpenSpecRemote::new(cfg(&srv.url()))
        .with_header_hook(Arc::new(|| vec![("x-test-hook".into(), "value-1".into())]));
    assert!(text(r.list(&[]).await).starts_with("store="));
    let seen = srv.headers();
    assert!(
        seen.iter().any(|h| h == "x-test-hook: value-1"),
        "headers seen: {seen:?}"
    );
    // a hook that returns something that is no header is an unavailable connect, not a panic
    let bad = OpenSpecRemote::new(cfg(&srv.url()))
        .with_header_hook(Arc::new(|| vec![("bad name".into(), "v".into())]));
    let e: CoreError = bad.list(&[]).await.unwrap_err().into();
    assert_unavailable(e);
}

#[tokio::test(flavor = "multi_thread")]
async fn g_tool_check_against_the_mock_and_against_missing_names() {
    let srv = Server::start(0);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    let mut offered = r.list_tools().await.unwrap();
    offered.sort();
    assert_eq!(offered, ["list", "new", "status"]);
    let check = r.check_tools().await.unwrap();
    assert!(check.is_compatible(), "{}", check.describe());
    assert!(check.missing.is_empty());

    let c = ToolCheck::from_offered(vec!["list".into(), "propose".into()]);
    assert!(!c.is_compatible());
    assert_eq!(c.missing, ["new", "status"]);
    let d = c.describe();
    assert!(
        d.contains("new, status") && d.contains("list, propose"),
        "{d}"
    );

    // an endpoint nobody answers: the question itself fails (not "incompatible")
    let r = OpenSpecRemote::new(cfg(&format!("http://127.0.0.1:{}/mcp", dead_port())));
    assert!(matches!(
        r.check_tools().await,
        Err(OpenspecError::Unavailable(_))
    ));
}

#[test]
fn h_answers_are_read_into_binone_types_and_mismatches_are_told() {
    let l = parse_change_list(r#"{"changes":[{"name":"a","x":1},{"name":"b"}]}"#).unwrap();
    assert_eq!(
        l.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(parse_change_list(r#"[{"name":"a"}]"#).unwrap().len(), 1);
    assert!(parse_change_list("store=default changes=")
        .unwrap_err()
        .contains("not JSON"));
    assert!(parse_change_list(r#"{"items":[]}"#)
        .unwrap_err()
        .contains("`changes`"));
    assert!(parse_change_list(r#"[{"title":"a"}]"#)
        .unwrap_err()
        .contains("`name`"));

    let s = parse_change_status(
        r#"{"changeName":"a","isComplete":false,"artifacts":[{"id":"proposal","status":"done"}]}"#,
    )
    .unwrap();
    assert_eq!(s.change_name, "a");
    assert_eq!(s.is_complete, Some(false));
    assert_eq!(s.artifacts[0].id, "proposal");
    assert!(parse_change_status(r#"{"name":"a"}"#)
        .unwrap_err()
        .contains("`changeName`"));
}

#[test]
fn i_error_kind_agrees_with_the_converted_kind() {
    let lost = OpenspecError::ConnectionLost {
        tool: "new",
        detail: "x".into(),
    };
    assert_eq!(lost.kind(), "external_outcome_unknown");
    let read = OpenspecError::ConnectionLost {
        tool: "list",
        detail: "x".into(),
    };
    assert_eq!(read.kind(), "external_unavailable");
}
