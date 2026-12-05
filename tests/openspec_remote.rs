//! The openspec-mcp boundary against a small MCP server on a real TCP port
//! (in-process, in its own runtime so it can be stopped and brought back on
//! the same port).
//!
//! `new_change` is deprecated (kept for the 1.0.0 form), and is still tested.
#![allow(deprecated)]

use binone::boundary::{Boundaries, OpenSpecClient};
use binone::config::Config;
use binone::error::{CoreError, ErrorKind, ExternalService, UnavailableReason};
use binone::model::RequestId;
use binone::openspec::{
    parse_change_list, parse_change_status, parse_requirement_list, read_answer, Filter, ListForm,
    NewArtifact, NewChange, NewRequirement, OpenSpecRemote, OpenspecError, RemoteConfig,
    RequirementUpdate, ToolCheck, ToolOutput, UNSUPPORTED_OPERATIONS,
};
use binone::service::{SaveDraft, Service};
use binone::store::Store;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "common/mock_openspec.rs"]
mod mock_openspec;
use mock_openspec::{Mock, MockOdd, MockV2, Received, StateV2};

/// Which form of openspec-mcp the mock server has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    /// `list(store, args)`, `new`, `status`.
    V1,
    /// `list(store, artifact, filter)`, `create`, `change`, `update`, `status`.
    V2,
    /// V2 as openspec-mcp 2.1.0: `show` takes `id` too (required: `store`,
    /// `artifact`) and serverInfo says "2.1.0".
    V21,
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
    /// What the newer mock keeps (unused by the 1.0.0 form).
    state: Arc<Mutex<StateV2>>,
    /// Names of every `tools/call` that reached the server (read from the HTTP
    /// request body, so a call to a tool the server does not have is counted too).
    calls: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn start(port: u16) -> Server {
        Self::start_form(port, Form::V1)
    }

    fn start_form(port: u16, form: Form) -> Server {
        Self::start_with(port, form, StateV2::default())
    }

    /// The newer mock, starting from `initial` (what is read when a session
    /// is made must be set here).
    fn start_with(port: u16, form: Form, initial: StateV2) -> Server {
        let state = Arc::new(Mutex::new(initial));
        let kept = state.clone();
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
        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls2 = calls.clone();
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
            let service = match form {
                Form::V1 => {
                    let changes = Arc::new(Mutex::new(Vec::new()));
                    axum::Router::new().nest_service(
                        "/mcp",
                        StreamableHttpService::<Mock, LocalSessionManager>::new(
                            move || Ok(Mock::with_state(changes.clone(), rc.clone())),
                            Default::default(),
                            StreamableHttpServerConfig::default(),
                        ),
                    )
                }
                Form::V2 | Form::V21 => {
                    if form == Form::V21 {
                        state.lock().unwrap().show_by_id = true;
                    }
                    axum::Router::new().nest_service(
                        "/mcp",
                        StreamableHttpService::<MockV2, LocalSessionManager>::new(
                            move || Ok(MockV2::with_state(state.clone(), rc.clone())),
                            Default::default(),
                            StreamableHttpServerConfig::default(),
                        ),
                    )
                }
            };
            let router = service.layer(axum::middleware::from_fn(
                move |req: axum::extract::Request, next: axum::middleware::Next| {
                    let s = s2.clone();
                    let calls = calls2.clone();
                    async move {
                        for (k, v) in req.headers() {
                            s.lock()
                                .unwrap()
                                .push(format!("{}: {}", k, v.to_str().unwrap_or("")));
                        }
                        let (parts, body) = req.into_parts();
                        let bytes = axum::body::to_bytes(body, 1 << 22)
                            .await
                            .unwrap_or_default();
                        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                            let msgs = match v {
                                serde_json::Value::Array(a) => a,
                                one => vec![one],
                            };
                            for m in msgs {
                                if m["method"] == "tools/call" {
                                    calls.lock().unwrap().push(
                                        m["params"]["name"].as_str().unwrap_or("").to_string(),
                                    );
                                }
                            }
                        }
                        next.run(axum::extract::Request::from_parts(
                            parts,
                            axum::body::Body::from(bytes),
                        ))
                        .await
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
            state: kept,
            calls,
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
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

/// The store of the configuration (its default).
const STORE: &str = "default";

fn cfg(url: &str) -> RemoteConfig {
    let mut c = RemoteConfig::new(url);
    c.connect_timeout = Duration::from_secs(3);
    c.call_timeout = Duration::from_secs(3);
    c
}

fn text(r: Result<ToolOutput, OpenspecError>) -> String {
    r.unwrap_or_else(|e| panic!("{e}")).text
}

/// The id of the requirement the mock keeps for the change `change`.
fn requirement_of(srv: &Server, change: &str) -> String {
    srv.state
        .lock()
        .unwrap()
        .requirements
        .iter()
        .find(|r| r.change.as_deref() == Some(change))
        .unwrap_or_else(|| panic!("no requirement has the change {change:?}"))
        .id
        .clone()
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
    let listed = r.list(&["--json"]).await.unwrap();
    assert_eq!(listed.stderr, "");
    assert_eq!(parse_change_list(&listed.text).unwrap().len(), 0);
    // `new`: stdout is the answer, the progress line on stderr is kept apart
    let created = r.new_change(&["c1", "--description", "d"]).await.unwrap();
    assert_eq!(created.text, "Created change 'c1'");
    assert_eq!(created.stderr, "- Creating change 'c1'...\n");
    let listed = r.list(&["--json"]).await.unwrap();
    let names: Vec<_> = parse_change_list(&listed.text)
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["c1"]);
    // status: `--change <name> --json`; stdout alone is JSON, stderr text must not break it
    let raw = r.status_of(&["--change", "c1", "--json"]).await.unwrap();
    assert!(!raw.stderr.is_empty());
    let st = r.status_of_change(STORE, "c1").await.unwrap();
    assert_eq!(st, parse_change_status(&raw.text).unwrap());
    assert_eq!(st.change_name, "c1");
    assert_eq!(st.is_complete, Some(false));
    assert_eq!(st.artifacts[0].id, "proposal");
    assert_eq!(st.artifacts[0].status, "ready");
    // a positional argument fails as the real CLI does: isError, with its text
    match r.status_of(&["c1", "--json"]).await {
        Err(OpenspecError::ToolFailed(m)) => assert_eq!(m, mock_openspec::STATUS_TOO_MANY),
        other => panic!("{other:?}"),
    }
    // the tool's own failure is told apart from "unavailable", and carries stderr
    match r.new_change(&["c1"]).await {
        Err(OpenspecError::ToolFailed(m)) => {
            assert!(
                m.contains("already exists") && m.starts_with("stderr:"),
                "{m}"
            )
        }
        other => panic!("{other:?}"),
    }
    match r.status_of_change(STORE, "nope").await {
        Err(OpenspecError::ToolFailed(m)) => assert!(m.contains("not found"), "{m}"),
        other => panic!("{other:?}"),
    }
    // stdout that is not JSON keeps the "not JSON" error
    let plain = r.list(&[]).await.unwrap();
    assert!(parse_change_list(&plain.text)
        .unwrap_err()
        .contains("not JSON"));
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
    b.requirements = remote.clone();
    let mut config = Config::default();
    config.openspec.endpoint = Some("http://127.0.0.1:1/mcp".into());
    let svc = Service::new(
        Arc::new(Store::open_in_memory().unwrap()),
        Arc::new(config),
        b,
    )
    .unwrap();
    // a save fails as unavailable and nothing is kept; binone itself still answers
    let input = || SaveDraft {
        title: "t".into(),
        project: "p".into(),
        kind: "task".into(),
        ..Default::default()
    };
    assert_unavailable(svc.save_draft_routed(input()).await.unwrap_err());
    assert!(svc.list_projects().unwrap().is_empty());

    // dropped while a call is waiting for its answer
    let mut srv = Server::start(0);
    let live = Arc::new(OpenSpecRemote::new(cfg(&srv.url())));
    assert!(text(live.list(&[]).await).starts_with("store="));
    let l2 = live.clone();
    let pending = tokio::spawn(async move { l2.status_of_change(STORE, "hang").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    srv.stop();
    let started = Instant::now();
    let e: CoreError = pending.await.unwrap().unwrap_err().into();
    assert_unavailable(e);
    assert!(started.elapsed() < Duration::from_secs(10));
    // and binone still answers, saving fails as unavailable
    assert_unavailable(svc.save_draft_routed(input()).await.unwrap_err());
    assert!(svc.list_projects().unwrap().is_empty());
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
    match r.status_of_change(STORE, "hang").await {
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
    // the tool list is read once per connection; with it known, the request is sent
    assert!(r.check_tools().await.unwrap().has_legacy_new());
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
    let pending = tokio::spawn(async move { r2.status_of_change(STORE, "hang").await });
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
    // all 6 operations map to a distinguishable error with a stated gap
    // (openspec-mcp has no history, so there is no history operation to refuse)
    assert_eq!(UNSUPPORTED_OPERATIONS.len(), 6);
    let mut names = std::collections::HashSet::new();
    for op in UNSUPPORTED_OPERATIONS {
        let e = OpenspecError::Unsupported(op);
        assert_eq!(e.kind(), "unsupported_by_openspec_mcp");
        assert!(e.to_string().contains(op.missing()));
        let c: CoreError = e.into();
        assert_eq!(c.kind(), ErrorKind::ExternalUnavailable);
        names.insert(op.name());
    }
    assert_eq!(names.len(), 6);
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
    assert_eq!(c.missing, ["status", "create", "change", "update"]);
    let d = c.describe();
    assert!(
        d.contains("status, create, change, update") && d.contains("list, propose"),
        "{d}"
    );
    // the newer form is as compatible as the 1.0.0 form
    let c = ToolCheck::from_offered(
        ["list", "create", "change", "update", "status"]
            .map(String::from)
            .to_vec(),
    );
    assert!(c.is_compatible() && c.has_new_form() && !c.has_legacy_new());
    let c = ToolCheck::from_offered(["list", "create", "status"].map(String::from).to_vec());
    assert_eq!(c.missing, ["change", "update"]);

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

#[test]
fn j_status_args_are_option_form() {
    use binone::openspec::status_args;
    assert_eq!(status_args("a"), ["--change", "a", "--json"]);
}

// ------------------------------------------------- the newer form (v2 mock)

fn tool_failed(e: OpenspecError) -> String {
    match e {
        OpenspecError::ToolFailed(m) => m,
        other => panic!("expected the other side's failure, got {other:?}"),
    }
}

fn not_supported_text(e: OpenspecError) -> String {
    assert_eq!(e.kind(), "unsupported_by_openspec_mcp", "{e:?}");
    assert!(matches!(e, OpenspecError::NotSupported { .. }), "{e:?}");
    let m = e.to_string();
    assert!(m.contains("openspec-mcp 未対応"), "{m}");
    // it is "refused", not unavailable and not "outcome unknown"
    let c: CoreError = e.into();
    match c {
        CoreError::ExternalUnavailable {
            reason: UnavailableReason::Refused,
            detail,
            ..
        } => assert!(
            detail.starts_with("unsupported_by_openspec_mcp"),
            "{detail}"
        ),
        other => panic!("{other:?}"),
    }
    m
}

#[tokio::test(flavor = "multi_thread")]
async fn k_v2_every_method_works_and_filter_matches() {
    let srv = Server::start_form(0, Form::V2);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    let check = r.check_tools().await.unwrap();
    assert!(check.is_compatible() && check.has_new_form() && !check.has_legacy_new());
    assert_eq!(
        r.tool_set().await.unwrap().list_form(),
        Some(ListForm::Artifact)
    );

    // requirement: create (status defaults to draft), list without body
    let id1 = r
        .create_requirement(&NewRequirement {
            title: "Login".into(),
            body: "people log in".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(id1.len(), 36, "{id1}");
    let id2 = r
        .create_requirement(&NewRequirement {
            title: "Logout".into(),
            body: "people log out".into(),
            status: Some("open".into()),
        })
        .await
        .unwrap();
    // change: the answer is the change name; a duplicate is the other side's failure
    let nc = NewChange {
        name: "add-auth".into(),
        description: Some("login".into()),
        requirement: Some(id2.clone()),
        ..Default::default()
    };
    // 7.0.0: the change is linked to a requirement by the `change` tool
    assert_eq!(r.create_change(&nc).await.unwrap(), "add-auth");
    assert!(tool_failed(r.create_change(&nc).await.unwrap_err()).contains("already exists"));
    let names: Vec<_> = r
        .list_changes(None)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["add-auth"]);
    assert_eq!(
        r.list_changes(Some(&Filter::new("name", "add-auth")))
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(r
        .list_changes(Some(&Filter::new("name", "other")))
        .await
        .unwrap()
        .is_empty());

    let all = r.list_requirements(None).await.unwrap();
    assert_eq!(all.len(), 2);
    let first = all.iter().find(|x| x.id == id1).unwrap();
    assert_eq!(first.title.as_deref(), Some("Login"));
    assert_eq!(first.state(), "draft");
    assert_eq!(first.status, None, "5.0.0 gives `steps`, not `status`");
    assert_eq!(first.change, None, "an item that is not there stays None");
    assert!(first.updated_at.is_some());
    let second = all.iter().find(|x| x.id == id2).unwrap();
    assert_eq!(second.change.as_deref(), Some("add-auth"));
    // the input: `store`, `artifact` and `params` on the top level, the items in `params`
    {
        let st = srv.state.lock().unwrap();
        let calls = &st.create_calls;
        assert_eq!(calls.len(), 2);
        for c in calls {
            assert_eq!(c.inputs, ["store", "artifact", "params"]);
        }
        assert_eq!(
            calls[0].params,
            serde_json::json!({"title": "Login", "body": "people log in"})
        );
        assert_eq!(
            calls[1].params,
            serde_json::json!({
                "title": "Logout", "body": "people log out",
                "steps": "open"
            })
        );
    }

    // filter: match, no match, a key no item has, a key only some items have
    let ids = |v: Vec<binone::openspec::RequirementSummary>| {
        v.into_iter().map(|x| x.id).collect::<Vec<_>>()
    };
    let f = |k: &str, v: &str| Filter::new(k, v);
    assert_eq!(
        ids(r
            .list_requirements(Some(&f("steps", "draft")))
            .await
            .unwrap()),
        std::slice::from_ref(&id1)
    );
    assert_eq!(
        ids(r
            .list_requirements(Some(&f("steps", "open")))
            .await
            .unwrap()),
        std::slice::from_ref(&id2)
    );
    assert!(r
        .list_requirements(Some(&f("steps", "done")))
        .await
        .unwrap()
        .is_empty());
    assert!(r
        .list_requirements(Some(&f("nokey", "x")))
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        ids(r
            .list_requirements(Some(&f("change", "add-auth")))
            .await
            .unwrap()),
        std::slice::from_ref(&id2)
    );

    // schema artifacts
    let art = |a: &str, cap: Option<&str>| NewArtifact {
        artifact: a.into(),
        change: "add-auth".into(),
        requirement: id2.clone(),
        body: "## Why".into(),
        capability: cap.map(String::from),
    };
    assert!(!r
        .create_artifact(&art("proposal", None))
        .await
        .unwrap()
        .is_empty());
    assert!(!r
        .create_artifact(&art("specs", Some("user-auth")))
        .await
        .unwrap()
        .is_empty());
    assert!(
        tool_failed(r.create_artifact(&art("specs", None)).await.unwrap_err())
            .contains("capability")
    );
    assert!(
        tool_failed(r.create_artifact(&art("steps", None)).await.unwrap_err()).contains("schema")
    );
    let mut missing = art("proposal", None);
    missing.change = "no-such-change".into();
    assert!(tool_failed(r.create_artifact(&missing).await.unwrap_err()).contains("does not exist"));

    // update: only the items given change; the answer is the id
    let got = r
        .update_requirement(
            &id1,
            &RequirementUpdate {
                status: Some("open".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(got, id1);
    let now = r.list_requirements(None).await.unwrap();
    let u = now.iter().find(|x| x.id == id1).unwrap();
    assert_eq!(
        (Some(u.state()), u.change.as_deref(), u.title.as_deref()),
        (Some("open"), None, Some("Login"))
    );
    assert!(u.updated_at > first.updated_at);
    r.update_requirement(
        &id1,
        &RequirementUpdate {
            title: Some("Sign in".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let now = r
        .list_requirements(Some(&f("title", "Sign in")))
        .await
        .unwrap();
    assert_eq!(ids(now), std::slice::from_ref(&id1));
    // an id without a document is an error; nothing is created by it
    let e = r
        .update_requirement(
            "00000000-0000-4000-8000-000000000000",
            &RequirementUpdate {
                title: Some("x".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(tool_failed(e).contains("no requirement"));
    assert_eq!(r.list_requirements(None).await.unwrap().len(), 2);
    // the other side's failure is not "outcome unknown"
    let e = r.create_change(&nc).await.unwrap_err();
    assert_eq!(e.kind(), "external_tool_failed");
    let c: CoreError = e.into();
    assert_ne!(c.kind(), ErrorKind::ExternalOutcomeUnknown);
}

/// `update` of a requirement sends `store`, `artifact` and `id` on the top
/// level and only the items that have a value in `params`: body only keeps
/// the title, status `open` only keeps the rest, status `draft` goes back alone.
#[tokio::test(flavor = "multi_thread")]
async fn k_v2_update_sends_only_the_given_items_in_params() {
    let srv = Server::start_form(0, Form::V2);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    let id = r
        .create_requirement(&NewRequirement {
            title: "Login".into(),
            body: "people log in".into(),
            status: Some("draft".into()),
        })
        .await
        .unwrap();
    let doc = |srv: &Server| {
        let st = srv.state.lock().unwrap();
        let x = st.requirements.iter().find(|x| x.id == id).unwrap();
        (
            x.title.clone(),
            x.status.clone(),
            x.change.clone(),
            x.body.clone(),
        )
    };
    let last = |srv: &Server| {
        let st = srv.state.lock().unwrap();
        let c = st.updates.last().unwrap().clone();
        (c.inputs, c.params)
    };
    let top = ["store", "artifact", "id", "params"]
        .map(String::from)
        .to_vec();

    // body only: the title stays
    let body = RequirementUpdate {
        body: Some("people sign in".into()),
        ..Default::default()
    };
    assert_eq!(r.update_requirement(&id, &body).await.unwrap(), id);
    assert_eq!(last(&srv), (top.clone(), vec!["body".to_string()]));
    assert_eq!(
        doc(&srv),
        (
            "Login".to_string(),
            "draft".to_string(),
            None,
            "people sign in".to_string()
        )
    );

    // status `open` only: the other items stay
    let open = RequirementUpdate {
        status: Some("open".into()),
        ..Default::default()
    };
    r.update_requirement(&id, &open).await.unwrap();
    assert_eq!(last(&srv), (top.clone(), vec!["steps".to_string()]));
    assert_eq!(
        doc(&srv),
        (
            "Login".to_string(),
            "open".to_string(),
            None,
            "people sign in".to_string()
        )
    );

    // back to `draft`: `params` has `status` only
    let back = RequirementUpdate {
        status: Some("draft".into()),
        ..Default::default()
    };
    r.update_requirement(&id, &back).await.unwrap();
    assert_eq!(last(&srv), (top, vec!["steps".to_string()]));
    assert_eq!(doc(&srv).1, "draft");
}

/// The v2 mock answers a missing or wrong input with `isError: true` (the
/// specification's input checks), seen through a raw client.
#[tokio::test(flavor = "multi_thread")]
async fn l_v2_mock_checks_its_inputs_as_specified() {
    use rmcp::model::{CallToolRequestParams, ClientConfig, ProtocolVersion};
    use rmcp::service::ServiceExt;
    use rmcp::transport::streamable_http_client::{
        StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
    };
    use serde_json::{json, Value};
    let srv = Server::start_form(0, Form::V2);
    let client = ClientConfig::default()
        .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
        .serve(StreamableHttpClientTransport::from_config(
            StreamableHttpClientTransportConfig::with_uri(srv.url().as_str()),
        ))
        .await
        .unwrap();
    let peer = client.peer().clone();
    let call = |tool: &'static str, args: Value| {
        let peer = peer.clone();
        async move {
            let Value::Object(m) = args else { panic!() };
            let res = peer
                .call_tool(CallToolRequestParams::new(tool).with_arguments(m))
                .await
                .unwrap_or_else(|e| panic!("{tool}: protocol error instead of isError: {e}"));
            let t = res.content[0].as_text().unwrap().text.clone();
            (res.is_error == Some(true), t)
        }
    };
    // good calls first: so that "unknown id" etc. have something to differ from
    let (e, id) = call(
        "create",
        json!({"store":"s","artifact":"requirement","params":{"title":"t","body":"b"}}),
    )
    .await;
    assert!(!e);
    let id: String = serde_json::from_str::<Value>(&id).expect("the answer is JSON")["id"]
        .as_str()
        .expect("the answer is {\"id\":\"<UUID>\"}")
        .to_string();
    let (e, _) = call(
        "change",
        json!({"store":"s","operation":"new","name":"c1","requirement":id}),
    )
    .await;
    assert!(!e);
    // (tool, input, text that must be in the failure)
    let bad: Vec<(&str, Value, &str)> = vec![
        ("list", json!({}), "store"),
        ("list", json!({"store":""}), "store"),
        ("list", json!({"store":"s","artifact":"specs"}), "artifact"),
        ("list", json!({"store":"s","filter":"status"}), "filter"),
        (
            "list",
            json!({"store":"s","filter":{"key":"status"}}),
            "filter",
        ),
        (
            "list",
            json!({"store":"s","filter":{"key":"status","value":1}}),
            "filter",
        ),
        (
            "list",
            json!({"store":"s","filter":{"key":"a","value":"b","x":"c"}}),
            "filter",
        ),
        (
            "create",
            json!({"artifact":"requirement","params":{"title":"t","body":"b"}}),
            "store",
        ),
        (
            "create",
            json!({"store":"s","title":"t","body":"b"}),
            "artifact",
        ),
        (
            "create",
            json!({"store":"s","artifact":"requirement","params":{"title":"t"}}),
            "body",
        ),
        (
            "create",
            json!({"store":"s","artifact":"requirement","params":{"body":"b"}}),
            "title",
        ),
        (
            "create",
            json!({"store":"s","artifact":"requirement"}),
            "params",
        ),
        (
            "create",
            json!({"store":"s","artifact":"requirement","body":"b","params":{"title":"t","body":"b"}}),
            "params",
        ),
        (
            "create",
            json!({"store":"s","schema":"spec-driven","artifact":"proposal","params":{"body":"b"}}),
            "change",
        ),
        (
            "create",
            json!({"store":"s","schema":"spec-driven","artifact":"specs","params":{"change":"c1","body":"b"}}),
            "capability",
        ),
        (
            "create",
            json!({"store":"s","schema":"spec-driven","artifact":"nonsense","params":{"change":"c1","body":"b"}}),
            "schema",
        ),
        ("change", json!({"store":"s","name":"c2"}), "operation"),
        ("change", json!({"store":"s","operation":"new"}), "name"),
        (
            "change",
            json!({"store":"s","operation":"new","name":"c1","goal":"g"}),
            "already exists",
        ),
        (
            "create",
            json!({"store":"s","artifact":"proposal","params":{"change":"c1","body":"b"}}),
            "schema",
        ),
        (
            "create",
            json!({"store":"s","schema":"other","artifact":"proposal","params":{"change":"c1","body":"b"}}),
            "schema",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement"}),
            "id",
        ),
        ("update", json!({"store":"s","id":id}), "artifact"),
        (
            "update",
            json!({"store":"s","artifact":"proposal","id":id}),
            "requirement",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":"nope","params":{"title":"x"}}),
            "no requirement",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id}),
            "params",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{}}),
            "params needs at least one of steps, tags, title, body",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{"schema":"x"}}),
            "schema",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{"schema":"x","title":"y"}}),
            "schema",
        ),
        (
            "create",
            json!({"store":"s","artifact":"requirement","schema":"x","params":{"title":"t","body":"b"}}),
            "belongs to no schema",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"schema":"x","params":{"title":"y"}}),
            "belongs to no schema",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{"steps":""}}),
            "steps and title must not be empty",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{"title":""}}),
            "steps and title must not be empty",
        ),
        // 7.0.0: a change is linked by the `change` tool, never in `params`
        (
            "create",
            json!({"store":"s","artifact":"requirement","params":{"title":"t","body":"b","change":"c1"}}),
            "params.change is not a field of requirement (it has title, body, steps, tags)",
        ),
        (
            "create",
            json!({"store":"s","artifact":"requirement","params":{"title":"t","body":"b","artifacts":[]}}),
            "params.artifacts is not a field of requirement",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{"change":"c1"}}),
            "params.change is not a field of requirement (it has title, body, steps, tags)",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{"artifacts":[]}}),
            "params.artifacts is not a field of requirement",
        ),
        (
            "change",
            json!({"store":"s","operation":"new","name":"c2"}),
            "new needs exactly one of requirement and goal",
        ),
        (
            "change",
            json!({"store":"s","operation":"new","name":"c2","goal":"g","requirement":id}),
            "new needs exactly one of requirement and goal",
        ),
        (
            "change",
            json!({"store":"s","operation":"new","name":"c2","requirement":id}),
            "already has a change",
        ),
        (
            "create",
            json!({"store":"s","schema":"spec-driven","artifact":"proposal","params":{"body":"b","change":"c1"}}),
            "requirement is required for proposal",
        ),
        (
            "create",
            json!({"store":"s","artifact":"requirement","params":{"title":"t","body":"b","status":"draft"}}),
            "params.status is not a field of requirement",
        ),
        (
            "update",
            json!({"store":"s","artifact":"requirement","id":id,"params":{"status":"open"}}),
            "params.status is not a field of requirement",
        ),
        (
            "show",
            json!({"store":"s","artifact":"requirement","change":"c9"}),
            "No requirement of change c9 in store s",
        ),
    ];
    for (tool, input, needle) in bad {
        let (is_error, text) = call(tool, input.clone()).await;
        assert!(is_error, "{tool} {input}: expected isError, got {text}");
        assert!(text.contains(needle), "{tool} {input}: {text}");
    }
    // nothing the failures asked for was done
    let (_, t) = call("list", json!({"store":"s","artifact":"requirement"})).await;
    assert_eq!(parse_requirement_list(&t).unwrap().len(), 1);
    // the declared inputs are what the client sniffs
    let tools = client.peer().list_all_tools().await.unwrap();
    let list = tools.iter().find(|t| t.name == "list").unwrap();
    let props = list.input_schema["properties"].as_object().unwrap();
    assert!(
        props.contains_key("artifact")
            && props.contains_key("filter")
            && !props.contains_key("args")
    );
    let mut names: Vec<_> = tools.iter().map(|t| t.name.to_string()).collect();
    names.sort();
    assert_eq!(
        names,
        ["change", "create", "list", "show", "status", "update"]
    );
    // no `new`; the version in serverInfo stays "1.0.0" (the form is told by the tools)
    assert!(!names.iter().any(|n| n == "new"));
    assert_eq!(
        client
            .peer_info()
            .unwrap()
            .server_info
            .as_ref()
            .unwrap()
            .version,
        "1.0.0"
    );
    // every tool declares all its items in `properties`
    let declared = [
        ("list", vec!["store", "artifact", "filter"]),
        ("create", vec!["store", "artifact", "schema", "params"]),
        (
            "change",
            vec![
                "store",
                "operation",
                "name",
                "description",
                "goal",
                "schema",
            ],
        ),
        ("update", vec!["store", "artifact", "id", "params"]),
        ("show", vec!["store", "change", "artifact", "capability"]),
        ("status", vec!["store", "args"]),
    ];
    for (tool, items) in declared {
        let t = tools.iter().find(|t| t.name == tool).unwrap();
        let props = t.input_schema["properties"].as_object().unwrap();
        for item in items {
            assert!(props.contains_key(item), "{tool} lacks `{item}`: {props:?}");
        }
    }
}

/// The 2.1.0 shape of the mock: `show` by `id` (no change needed, a draft
/// without a change too), a `change` that disagrees is an error, the schema
/// requires only `store` and `artifact`, serverInfo says "2.1.0". The 2.0.0
/// shape (`Form::V2`) has no `id` in `show` and says "1.0.0".
#[tokio::test(flavor = "multi_thread")]
async fn l_v21_mock_has_show_by_id_and_v2_has_not() {
    use rmcp::model::{CallToolRequestParams, ClientConfig, ProtocolVersion};
    use rmcp::service::ServiceExt;
    use rmcp::transport::streamable_http_client::{
        StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
    };
    use serde_json::{json, Value};
    for form in [Form::V2, Form::V21] {
        let new = form == Form::V21;
        let srv = Server::start_form(0, form);
        let client = ClientConfig::default()
            .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
            .serve(StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(srv.url().as_str()),
            ))
            .await
            .unwrap();
        let peer = client.peer().clone();
        let call = |tool: &'static str, args: Value| {
            let peer = peer.clone();
            async move {
                let Value::Object(m) = args else { panic!() };
                let res = peer
                    .call_tool(CallToolRequestParams::new(tool).with_arguments(m))
                    .await
                    .unwrap_or_else(|e| panic!("{tool}: {e}"));
                (
                    res.is_error == Some(true),
                    res.content[0].as_text().unwrap().text.clone(),
                )
            }
        };
        let version = client
            .peer_info()
            .unwrap()
            .server_info
            .as_ref()
            .unwrap()
            .version
            .clone();
        assert_eq!(version, if new { "2.1.0" } else { "1.0.0" });
        let tools = client.peer().list_all_tools().await.unwrap();
        let show = tools.iter().find(|t| t.name == "show").unwrap();
        let props = show.input_schema["properties"].as_object().unwrap();
        assert_eq!(props.contains_key("id"), new, "{props:?}");
        if new {
            let mut req: Vec<String> = show.input_schema["required"]
                .as_array()
                .map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
                .unwrap_or_default();
            req.sort();
            assert_eq!(req, ["artifact", "store"]);
        }
        // a draft with no change, and one with a change
        let (_, a) = call(
            "create",
            json!({"store":"s","artifact":"requirement","params":{"title":"t","body":"b"}}),
        )
        .await;
        let a = serde_json::from_str::<Value>(&a).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (_, b) = call(
            "create",
            json!({"store":"s","artifact":"requirement","params":{"title":"u","body":"b2"}}),
        )
        .await;
        let b = serde_json::from_str::<Value>(&b).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        // 7.0.0: the change is linked to the requirement by the `change` tool
        let (_, c) = call(
            "change",
            json!({"store":"s","operation":"new","name":"c1","requirement":b}),
        )
        .await;
        assert!(c.contains("c1"));
        if !new {
            // 2.0.0: `change` is needed; an `id` is not an item of `show`
            let (e, t) = call("show", json!({"store":"s","artifact":"requirement"})).await;
            assert!(e && t.contains("change"), "{t}");
            continue;
        }
        let (e, t) = call("show", json!({"store":"s","artifact":"requirement","id":a})).await;
        assert!(!e, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["requirements"].as_array().unwrap().len(), 1);
        assert_eq!(v["requirements"][0]["id"], a.as_str());
        assert_eq!(
            v["requirements"][0]["body"], "b\n",
            "a created body comes back with a newline at its end"
        );
        let (e, t) = call(
            "show",
            json!({"store":"s","artifact":"requirement","id":b,"change":"c1"}),
        )
        .await;
        assert!(!e, "{t}");
        // a change that disagrees with the document, or one the draft lacks
        for (id, change) in [(&b, "other"), (&a, "c1")] {
            let (e, t) = call(
                "show",
                json!({"store":"s","artifact":"requirement","id":id,"change":change}),
            )
            .await;
            assert!(e && t.contains("does not match"), "{t}");
        }
        let (e, _) = call(
            "show",
            json!({"store":"s","artifact":"requirement","id":"no-such"}),
        )
        .await;
        assert!(e);
        let (e, t) = call("show", json!({"store":"s"})).await;
        assert!(e || t.contains("artifact"), "{t}");
    }
}

/// `list` (changes) answers what 2.0.0 does and binone reads it.
#[tokio::test(flavor = "multi_thread")]
async fn l2_v2_change_list_has_the_shape_of_2_0_0_and_is_read() {
    let srv = Server::start_form(0, Form::V2);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    r.create_change(&NewChange {
        name: "c1".into(),
        goal: Some("g".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let (peer_text, got) = {
        use rmcp::model::{CallToolRequestParams, ClientConfig, ProtocolVersion};
        use rmcp::service::ServiceExt;
        use rmcp::transport::streamable_http_client::{
            StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
        };
        let client = ClientConfig::default()
            .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
            .serve(StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(srv.url().as_str()),
            ))
            .await
            .unwrap();
        let args = serde_json::json!({"store": "s"});
        let serde_json::Value::Object(m) = args else {
            panic!()
        };
        let res = client
            .peer()
            .call_tool(CallToolRequestParams::new("list").with_arguments(m))
            .await
            .unwrap();
        let text = res.content[0].as_text().unwrap().text.clone();
        (text.clone(), parse_change_list(&text).unwrap())
    };
    let v: serde_json::Value = serde_json::from_str(&peer_text).unwrap();
    let c = &v["changes"][0];
    for k in [
        "name",
        "completedTasks",
        "totalTasks",
        "lastModified",
        "status",
    ] {
        assert!(c.get(k).is_some(), "`{k}` missing: {v}");
    }
    assert!(v["root"].is_object(), "{v}");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].name, "c1");
    let via_remote = r.list_changes(None).await.unwrap();
    assert_eq!(via_remote, got);
}

/// A request whose answer is lost after it was sent: the outcome is unknown
/// (create, change and update alike); the other side's refusal is not.
#[tokio::test(flavor = "multi_thread")]
async fn m_v2_state_changing_calls_cut_after_sending_are_outcome_unknown() {
    macro_rules! cut_case {
        ($tag:expr, $setup:expr, $call:expr, $tool:expr) => {{
            let mut srv = Server::start_form(0, Form::V2);
            let r = Arc::new(OpenSpecRemote::new(cfg(&srv.url())));
            let setup: Box<dyn Fn(Arc<OpenSpecRemote>) -> _> = Box::new($setup);
            let tag: String = setup(r.clone()).await;
            let call = $call;
            let r2 = r.clone();
            let tag2 = tag.clone();
            let pending = tokio::spawn(async move { call(r2, tag2).await });
            let expect = $tag(&tag);
            srv.received.wait_for(&expect).await; // the request has reached the server
            srv.stop();
            let err = pending.await.unwrap().unwrap_err();
            assert!(
                matches!(
                    err,
                    OpenspecError::ConnectionLost { tool: $tool, .. }
                        | OpenspecError::Timeout { tool: $tool, .. }
                ),
                "{err:?}"
            );
            assert_eq!(err.kind(), "external_outcome_unknown");
            let e: CoreError = err.into();
            assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
        }};
    }
    cut_case!(
        |_: &String| "create:requirement".to_string(),
        |_r| async { String::new() },
        |r: Arc<OpenSpecRemote>, _t: String| async move {
            r.create_requirement(&NewRequirement {
                title: "hang".into(),
                body: "b".into(),
                ..Default::default()
            })
            .await
        },
        "create"
    );
    cut_case!(
        |_: &String| "change:hang".to_string(),
        |_r| async { String::new() },
        |r: Arc<OpenSpecRemote>, _t: String| async move {
            r.create_change(&NewChange {
                name: "hang".into(),
                goal: Some("g".into()),
                ..Default::default()
            })
            .await
        },
        "change"
    );
    cut_case!(
        |t: &String| format!("update:{t}"),
        |r: Arc<OpenSpecRemote>| async move {
            r.create_requirement(&NewRequirement {
                title: "t".into(),
                body: "b".into(),
                ..Default::default()
            })
            .await
            .unwrap()
        },
        |r: Arc<OpenSpecRemote>, id: String| async move {
            r.update_requirement(
                &id,
                &RequirementUpdate {
                    title: Some("hang".into()),
                    ..Default::default()
                },
            )
            .await
        },
        "update"
    );

    // no answer in time: also unknown
    let srv = Server::start_form(0, Form::V2);
    let mut c = cfg(&srv.url());
    c.call_timeout = Duration::from_millis(500);
    let r = OpenSpecRemote::new(c);
    let err = r
        .create_change(&NewChange {
            name: "hang".into(),
            goal: Some("g".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(srv.received.has("change:hang"));
    assert!(matches!(err, OpenspecError::Timeout { tool: "change", .. }));
    assert_eq!(err.kind(), "external_outcome_unknown");

    // cannot connect: nothing was sent, so "unavailable"
    let _ports = PORT_USE.lock().await;
    let r = OpenSpecRemote::new(cfg(&format!("http://127.0.0.1:{}/mcp", dead_port())));
    let e: CoreError = r
        .create_requirement(&NewRequirement::default())
        .await
        .unwrap_err()
        .into();
    assert_unavailable(e);

    // a reading call that is cut stays "unavailable"
    let mut srv = Server::start_form(0, Form::V2);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    assert!(r.list_requirements(None).await.unwrap().is_empty());
    srv.stop();
    let e = r.list_requirements(None).await.unwrap_err();
    assert_eq!(e.kind(), "external_unavailable");
    assert_unavailable(e.into());
}

/// A 1.0.0 openspec-mcp: the new operations are told apart as "not supported"
/// and are never sent (read from the HTTP requests the server got).
#[tokio::test(flavor = "multi_thread")]
async fn n_v1_new_operations_are_not_supported_and_not_sent() {
    let srv = Server::start_form(0, Form::V1);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    assert_eq!(
        r.tool_set().await.unwrap().list_form(),
        Some(ListForm::Legacy)
    );
    let create = r
        .create_requirement(&NewRequirement {
            title: "t".into(),
            body: "b".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(not_supported_text(create).contains("`create`"));
    let art = r
        .create_artifact(&NewArtifact {
            artifact: "proposal".into(),
            change: "c".into(),
            requirement: "r".into(),
            body: "b".into(),
            capability: None,
        })
        .await
        .unwrap_err();
    assert!(not_supported_text(art).contains("`create`"));
    let change = r
        .create_change(&NewChange {
            name: "c".into(),
            goal: Some("g".into()),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert!(not_supported_text(change).contains("`change`"));
    let update = r
        .update_requirement("id", &RequirementUpdate::default())
        .await
        .unwrap_err();
    assert!(not_supported_text(update).contains("`update`"));
    let reqs = r.list_requirements(None).await.unwrap_err();
    let m = not_supported_text(reqs);
    assert!(
        m.contains("`artifact`") && m.contains("list, new, status"),
        "{m}"
    );
    let filtered = r
        .list_changes(Some(&Filter::new("name", "x")))
        .await
        .unwrap_err();
    assert!(not_supported_text(filtered).contains("`filter`"));
    // none of them reached the server: no tools/call at all
    assert!(srv.calls().is_empty(), "sent: {:?}", srv.calls());
    for t in ["create", "change", "update"] {
        assert!(
            !srv.received.has(&format!("{t}:requirement")) && !srv.received.has(&format!("{t}:c"))
        );
    }

    // the 1.0.0 `list` still lists changes (a plain call, no filter) and `new` still works
    assert!(r.list_changes(None).await.unwrap().is_empty());
    assert_eq!(srv.calls(), ["list"]);
    let created = r.new_change(&["c1"]).await.unwrap();
    assert_eq!(created.text, "Created change 'c1'");
    let names: Vec<_> = r
        .list_changes(None)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["c1"]);
}

/// The newer form has no `new`: the old method is refused before sending.
#[tokio::test(flavor = "multi_thread")]
async fn o_v2_has_no_new_and_it_is_not_sent() {
    let srv = Server::start_form(0, Form::V2);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    let m = not_supported_text(r.new_change(&["c1"]).await.unwrap_err());
    assert!(m.contains("`new`") && m.contains("create"), "{m}");
    assert!(srv.calls().is_empty(), "sent: {:?}", srv.calls());
    // a connection with no `list` at all
    let t = binone::openspec::ToolSet::default();
    assert_eq!(t.list_form(), None);
}

/// A `list` whose input form cannot be told is called in the newer form, and a
/// refusal is "not supported".
#[tokio::test(flavor = "multi_thread")]
async fn p_unknown_list_form_is_tried_and_a_refusal_is_not_supported() {
    let received = Received::default();
    let rc = received.clone();
    let service: StreamableHttpService<MockOdd, LocalSessionManager> = StreamableHttpService::new(
        move || Ok(MockOdd::new(rc.clone())),
        Default::default(),
        StreamableHttpServerConfig::default(),
    );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", l.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(l, axum::Router::new().nest_service("/mcp", service))
            .await
            .unwrap();
    });
    let r = OpenSpecRemote::new(cfg(&url));
    assert_eq!(
        r.tool_set().await.unwrap().list_form(),
        Some(ListForm::Unknown)
    );
    let m = not_supported_text(r.list_requirements(None).await.unwrap_err());
    assert!(m.contains("not understood") && m.contains("neither"), "{m}");
    assert!(received.has("list:"), "it was tried");
    task.abort();
}

#[test]
fn q_answers_of_the_new_tools_are_read() {
    let l = parse_requirement_list(
        r#"{"requirements":[{"id":"u1","title":"t","status":"draft","change":"c","updatedAt":1700000000000},{"id":"u2","x":1}]}"#,
    )
    .unwrap();
    assert_eq!(l.len(), 2);
    assert_eq!(l[0].updated_at, Some(1_700_000_000_000));
    assert_eq!(
        (
            l[1].title.clone(),
            l[1].status.clone(),
            l[1].change.clone(),
            l[1].updated_at
        ),
        (None, None, None, None)
    );
    // `steps` is the state; a requirement from before 5.0.0 has `status`
    // only; none of the two (or an empty one) is a draft
    let l = parse_requirement_list(
        r#"{"requirements":[{"id":"a","steps":"open"},{"id":"b","status":"open"},{"id":"c"},{"id":"d","steps":""},{"id":"e","steps":"open","status":"draft"}]}"#,
    )
    .unwrap();
    let states: Vec<&str> = l.iter().map(|q| q.state()).collect();
    assert_eq!(states, ["open", "open", "draft", "draft", "open"]);
    let docs = binone::openspec::parse_requirement_show(
        r#"{"requirements":[{"id":"a","status":"open","body":"x"}]}"#,
    )
    .unwrap();
    assert_eq!(docs[0].state(), "open");
    assert!(parse_requirement_list("plain")
        .unwrap_err()
        .contains("not JSON"));
    assert!(parse_requirement_list(r#"{"changes":[]}"#)
        .unwrap_err()
        .contains("`requirements`"));
    assert!(
        parse_requirement_list(r#"{"requirements":[{"title":"t"}]}"#)
            .unwrap_err()
            .contains("`id`")
    );
    // an id or a change name: a JSON object (2.0.0), a JSON string, or bare text
    let uuid = "0b8c1f52-3f4e-4a56-9f3a-2f0d6a1c9e11";
    assert_eq!(
        read_answer("create", "id", &format!("{{\"id\":\"{uuid}\"}}")).unwrap(),
        uuid
    );
    assert_eq!(
        read_answer("update", "id", &format!(" {{\"id\": \"{uuid}\"}}\n")).unwrap(),
        uuid
    );
    assert_eq!(
        read_answer("change", "change", r#"{"change":"add-login"}"#).unwrap(),
        "add-login"
    );
    assert_eq!(read_answer("create", "id", "\"abc\"").unwrap(), "abc");
    assert_eq!(read_answer("create", "id", " abc\n").unwrap(), "abc");
    // an answer of the wrong shape is never stored as an id
    for bad in [
        "",
        "  ",
        "\"unterminated",
        "{}",
        r#"{"id":""}"#,
        r#"{"id":"  "}"#,
        r#"{"id":5}"#,
        r#"{"id":null}"#,
        r#"{"change":"x"}"#,
        r#"{"id":"a b"}"#,
        r#"{"id":"#,
        r#"["abc"]"#,
        "two words",
        "\"\"",
    ] {
        let e = read_answer("create", "id", bad).unwrap_err();
        assert_eq!(e.kind(), "external_outcome_unknown", "{bad:?}");
    }
    assert!(read_answer("change", "change", r#"{"id":"x"}"#).is_err());
    // an unreadable answer of a reading tool is not "unknown"
    let e = OpenspecError::BadAnswer {
        tool: "list",
        detail: "x".into(),
    };
    assert_eq!(e.kind(), "external_bad_answer");
}

// ------------------------------------------------ `status` of the newer mock

/// The status word the mock (or openspec-mcp) gives the artifact `artifact`.
fn status_word(st: &binone::openspec::ChangeStatus, artifact: &str) -> Option<String> {
    st.artifacts
        .iter()
        .find(|a| a.id == artifact)
        .map(|a| a.status.clone())
}

/// As the real openspec-mcp: `status` says `done` for an artifact whose
/// document the called store has, and `ready` when it has none. A document of
/// another store does not count.
#[tokio::test(flavor = "multi_thread")]
async fn r_v2_status_says_done_only_when_the_called_store_has_the_document() {
    const KIND: &str = "proposal";
    let srv = Server::start_form(0, Form::V2);
    let mut here = cfg(&srv.url());
    here.store = "here".into();
    let mut other = cfg(&srv.url());
    other.store = "other".into();
    let (here, other) = (OpenSpecRemote::new(here), OpenSpecRemote::new(other));
    here.create_change(&NewChange {
        name: "c1".into(),
        goal: Some("g".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let rid = requirement_of(&srv, "c1");
    // no document yet: ready
    assert_eq!(
        status_word(&here.status_of_change("here", &rid).await.unwrap(), KIND).as_deref(),
        Some("ready")
    );
    let requirement = srv
        .state
        .lock()
        .unwrap()
        .requirements
        .iter()
        .find(|r| r.change.as_deref() == Some("c1"))
        .unwrap()
        .id
        .clone();
    here.create_artifact(&NewArtifact {
        artifact: KIND.into(),
        change: "c1".into(),
        requirement,
        body: "# Why\n".into(),
        capability: None,
    })
    .await
    .unwrap();
    // the document is there: done
    assert_eq!(
        status_word(&here.status_of_change("here", &rid).await.unwrap(), KIND).as_deref(),
        Some("done")
    );
    // the same change asked in a store that has no such document: not done
    assert_eq!(
        status_word(&other.status_of_change("other", &rid).await.unwrap(), KIND).as_deref(),
        Some("ready")
    );
}

/// A raw MCP client of the mock: `(isError, text)` of a call, and the tool names.
struct RawClient {
    client: rmcp::service::RunningService<
        rmcp::service::RoleClient,
        rmcp::model::InitializeRequestParams,
    >,
}

impl RawClient {
    async fn connect(url: &str) -> RawClient {
        use rmcp::model::{ClientConfig, ProtocolVersion};
        use rmcp::service::ServiceExt;
        use rmcp::transport::streamable_http_client::{
            StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
        };
        let client = ClientConfig::default()
            .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
            .serve(StreamableHttpClientTransport::from_config(
                StreamableHttpClientTransportConfig::with_uri(url),
            ))
            .await
            .unwrap();
        RawClient { client }
    }

    async fn call(&self, tool: &'static str, args: serde_json::Value) -> (bool, String) {
        let serde_json::Value::Object(m) = args else {
            panic!()
        };
        let res = self
            .client
            .peer()
            .call_tool(rmcp::model::CallToolRequestParams::new(tool).with_arguments(m))
            .await
            .unwrap_or_else(|e| panic!("{tool}: protocol error instead of isError: {e}"));
        let t = res.content[0].as_text().unwrap().text.clone();
        (res.is_error == Some(true), t)
    }

    async fn tool_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .client
            .peer()
            .list_all_tools()
            .await
            .unwrap()
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        names.sort();
        names
    }
}

/// The four failures of `status` a test can switch on in the newer mock: each
/// changes what the mock answers (the fourth: the tools it offers). Without a
/// switch the answer is the usual one.
#[tokio::test(flavor = "multi_thread")]
async fn s_v2_status_failures_can_be_switched_on() {
    use serde_json::json;
    const KIND: &str = "proposal";
    let srv = Server::start_form(0, Form::V2);
    let raw = RawClient::connect(&srv.url()).await;
    let (e, _) = raw
        .call(
            "change",
            json!({"store":"s","operation":"new","name":"c1","goal":"g"}),
        )
        .await;
    assert!(!e);
    let ask = json!({"store":"s","requirement":requirement_of(&srv,"c1"),"args":["--json"]});
    // nothing switched: the usual answer, with the artifact in it
    let (e, usual) = raw.call("status", ask.clone()).await;
    assert!(!e, "{usual}");
    let st = parse_change_status(&usual).unwrap();
    assert_eq!(status_word(&st, KIND).as_deref(), Some("ready"));

    // 1. refused: isError with the refusal text
    srv.state.lock().unwrap().status_refused = true;
    let (e, t) = raw.call("status", ask.clone()).await;
    assert!(e && t == mock_openspec::STATUS_REFUSED, "{t}");
    srv.state.lock().unwrap().status_refused = false;

    // 2. an answer that cannot be read: a success whose text is not the JSON
    srv.state.lock().unwrap().status_unreadable = true;
    let (e, t) = raw.call("status", ask.clone()).await;
    assert!(!e && t == mock_openspec::STATUS_UNREADABLE, "{t}");
    assert!(parse_change_status(&t).is_err());
    srv.state.lock().unwrap().status_unreadable = false;

    // 3. the artifact named is left out of the answer; the others stay
    srv.state.lock().unwrap().status_omit = vec![KIND.to_string()];
    let (e, t) = raw.call("status", ask.clone()).await;
    assert!(!e, "{t}");
    let st = parse_change_status(&t).unwrap();
    assert_eq!(status_word(&st, KIND), None);
    assert!(!st.artifacts.is_empty(), "{t}");
    srv.state.lock().unwrap().status_omit.clear();

    // switched back: the usual answer again
    let (e, t) = raw.call("status", ask.clone()).await;
    assert!(!e && t == usual, "{t}");
    // every one of them was received by the tool
    assert_eq!(srv.received.tags("status").len(), 5);

    // 4. `status` is not offered (read when the mock is made)
    assert!(raw.tool_names().await.iter().any(|n| n == "status"));
    let mut initial = StateV2::default();
    initial.hide_status = true;
    let hidden = Server::start_with(0, Form::V2, initial);
    let raw = RawClient::connect(&hidden.url()).await;
    assert_eq!(
        raw.tool_names().await,
        ["change", "create", "list", "show", "update"]
    );
}

/// 8.0.0: `status` without `requirement` is refused (the
/// tool does not run), so a caller that does not send it never gets an answer.
#[tokio::test(flavor = "multi_thread")]
async fn u_status_without_requirement_is_an_argument_error() {
    let srv = Server::start_form(0, Form::V2);
    let raw = RawClient::connect(&srv.url()).await;
    // (the real one answers a protocol error -32602; the mock's input check
    // answers the same refusal as an error result)
    let (is_error, t) = raw
        .call("status", serde_json::json!({"store":"s","args":["--json"]}))
        .await;
    assert!(is_error && t.contains("requirement"), "{t}");
    assert!(!srv.received.any("status"));
}

/// The `status` of one change is read in the store it is given, and is
/// checked before it is sent, like `show`.
#[tokio::test(flavor = "multi_thread")]
async fn t_status_is_read_in_the_given_store_and_its_failures_are_told_apart() {
    let srv = Server::start_form(0, Form::V2);
    let r = OpenSpecRemote::new(cfg(&srv.url()));
    r.create_change(&NewChange {
        name: "c1".into(),
        goal: Some("g".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let rid = requirement_of(&srv, "c1");
    // the store given is the store sent (not the one of the configuration)
    let st = r.status_of_change("elsewhere", &rid).await.unwrap();
    assert_eq!(st.change_name, "c1");
    r.status_of_change(STORE, &rid).await.unwrap();
    assert_eq!(
        srv.state.lock().unwrap().status_stores,
        ["elsewhere", STORE]
    );

    // refused: the other side's failure, with its text
    srv.state.lock().unwrap().status_refused = true;
    assert_eq!(
        tool_failed(r.status_of_change(STORE, &rid).await.unwrap_err()),
        mock_openspec::STATUS_REFUSED
    );
    srv.state.lock().unwrap().status_refused = false;

    // an answer that cannot be read: not "unknown", not "unavailable"
    srv.state.lock().unwrap().status_unreadable = true;
    match r.status_of_change(STORE, &rid).await.unwrap_err() {
        e @ OpenspecError::BadAnswer { tool: "status", .. } => {
            assert_eq!(e.kind(), "external_bad_answer")
        }
        other => panic!("{other:?}"),
    }
    srv.state.lock().unwrap().status_unreadable = false;
    assert_eq!(srv.received.tags("status").len(), 4);

    // a peer that offers no `status`: nothing is sent
    let mut initial = StateV2::default();
    initial.hide_status = true;
    let hidden = Server::start_with(0, Form::V2, initial);
    let r = OpenSpecRemote::new(cfg(&hidden.url()));
    let m = not_supported_text(r.status_of_change(STORE, &rid).await.unwrap_err());
    assert!(m.contains("tool `status`"), "{m}");
    assert!(hidden.calls().is_empty(), "{:?}", hidden.calls());
    assert!(!hidden.received.any("status"));
}
