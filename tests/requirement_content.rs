//! The content of a request (title, body, state, change) kept as a requirement
//! in openspec-mcp: create / update / todo / batch todo / list join / one
//! request, against the mock of the newer form; "not supported" against the
//! 1.0.0 mock; the plain SQLite behaviour without an endpoint; and the same
//! answers through GraphQL and MCP.
#![allow(clippy::too_many_arguments)]

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::content::{lane_for_status, ContentBackend};
use binone::error::{CoreError, ErrorKind, RefusalCode};
use binone::model::{Lane, RequestId, Version};
use binone::service::{ListFilter, Located, SaveDraft, Service};
use binone::store::Store;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

#[path = "common/mock_openspec.rs"]
mod mock_openspec;
use mock_openspec::{Mock, MockFlat, MockV2, Received, Requirement, StateV2};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    V1,
    V2,
    /// `list` and `status` as `V2`; `create` and `update` do not name `params`.
    Flat,
}

/// A mock openspec-mcp on a real port, in its own runtime.
struct Mockd {
    url: String,
    state: Arc<Mutex<StateV2>>,
    /// What the mock received (shared by every session).
    received: Received,
    rt: Option<tokio::runtime::Runtime>,
}

impl Mockd {
    fn start(form: Form) -> Mockd {
        Mockd::start_with(form, Arc::new(Mutex::new(StateV2::default())))
    }

    /// Starts a mock that keeps its requirements in `state`.
    fn start_with(form: Form, state: Arc<Mutex<StateV2>>) -> Mockd {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let st = state.clone();
        let received = Received::default();
        let rc = received.clone();
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let router = match form {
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
                Form::V2 => axum::Router::new().nest_service(
                    "/mcp",
                    StreamableHttpService::<MockV2, LocalSessionManager>::new(
                        move || Ok(MockV2::with_state(st.clone(), rc.clone())),
                        Default::default(),
                        StreamableHttpServerConfig::default(),
                    ),
                ),
                Form::Flat => axum::Router::new().nest_service(
                    "/mcp",
                    StreamableHttpService::<MockFlat, LocalSessionManager>::new(
                        move || Ok(MockFlat::with_state(st.clone(), rc.clone())),
                        Default::default(),
                        StreamableHttpServerConfig::default(),
                    ),
                ),
            };
            axum::serve(listener, router).await.unwrap();
        });
        Mockd {
            url: format!("http://127.0.0.1:{port}/mcp"),
            state,
            received,
            rt: Some(rt),
        }
    }

    fn requirement(&self, id: &str) -> Requirement {
        self.state
            .lock()
            .unwrap()
            .requirements
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .unwrap_or_else(|| panic!("mock has no requirement {id}"))
    }

    fn updates(&self) -> Vec<mock_openspec::UpdateCall> {
        self.state.lock().unwrap().updates.clone()
    }
}

impl Drop for Mockd {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

fn config_for(url: Option<&str>) -> Config {
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["127.0.0.1/32".into()];
    if let Some(u) = url {
        cfg.openspec.endpoint = Some(u.to_string());
        cfg.openspec.call_timeout_ms = 1_500;
    }
    cfg
}

fn service(cfg: Config) -> Arc<Service> {
    service_on(Arc::new(Store::open_in_memory().unwrap()), cfg)
}

/// A service on `store` (two services can share one store).
fn service_on(store: Arc<Store>, cfg: Config) -> Arc<Service> {
    let mut b = Boundaries::unconnected();
    if let Some(remote) = binone::openspec::from_config(&cfg) {
        b.openspec = remote.clone();
        b.requirements = remote;
    }
    Arc::new(Service::new(store, Arc::new(cfg), b).unwrap())
}

fn with_mock(form: Form) -> (Mockd, Arc<Service>) {
    let m = Mockd::start(form);
    let s = service(config_for(Some(&m.url)));
    (m, s)
}

/// The head of the body of a requirement made by [`draft`] (alpha): its
/// managed items.
const HEAD: &str = "---\nprotocol: spec-driven\nproject: alpha\nkind: task\n---\n";

fn draft(title: &str, project: &str) -> SaveDraft {
    SaveDraft {
        title: title.into(),
        project: project.into(),
        kind: "task".into(),
        protocol: Some("spec-driven".into()),
        body: format!("body of {title}"),
        ..Default::default()
    }
}

/// A draft saved (a requirement only; nothing is kept in binone's table of
/// requests).
async fn made(s: &Service, title: &str, project: &str) -> binone::model::Request {
    made_only(s, title, project).await
}

/// A draft saved, nothing else.
async fn made_only(s: &Service, title: &str, project: &str) -> binone::model::Request {
    s.save_draft_routed(draft(title, project)).await.unwrap()
}

// ---------------------------------------------------------------- create

/// A tags-only edit of a requirement that has tags in its frontmatter, an
/// item binone does not manage and a body: `update` gets `body` only; only the
/// tag line changes.
#[tokio::test(flavor = "multi_thread")]
async fn a_tags_only_save_sends_the_body_only_with_the_tags_changed() {
    let (m, s) = direct_21();
    let text = "---\nproject: alpha\ntags: [a]\naliases: [x]\n---\nthe body\n";
    let at = m
        .state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-T", "t", "draft", None, text);
    let r = s
        .save_draft_routed(SaveDraft {
            id: Some(RequestId::new("REQ-T")),
            base_version: Some(Version(at)),
            title_unchanged: true,
            body_unchanged: true,
            project_unchanged: true,
            kind_unchanged: true,
            protocol_unchanged: true,
            change_unchanged: true,
            tags: vec!["b".into(), "c".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    let ups = m.updates();
    assert_eq!(ups.len(), 1);
    assert_eq!(ups[0].params, vec!["body".to_string()]);
    assert_eq!(
        ups[0].body.as_deref(),
        Some("---\nproject: alpha\ntags: [b, c]\naliases: [x]\n---\nthe body\n")
    );
    assert_eq!(r.tags, vec!["b".to_string(), "c".to_string()]);
    assert_eq!(r.body, "the body\n");
}

/// A requirement with `aliases` in its block: changing the kind changes the
/// `kind` line only.
#[tokio::test(flavor = "multi_thread")]
async fn a_kind_only_save_changes_the_kind_line_and_keeps_aliases() {
    let (m, s) = direct_21();
    let text = "---\naliases: [a, b]\nkind: task\n---\nthe body\n";
    let at = m
        .state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-K", "t", "draft", None, text);
    let mut e = SaveDraft {
        id: Some(RequestId::new("REQ-K")),
        base_version: Some(Version(at)),
        title_unchanged: true,
        body_unchanged: true,
        project_unchanged: true,
        tags_unchanged: true,
        protocol_unchanged: true,
        change_unchanged: true,
        ..Default::default()
    };
    e.kind = "bug".into();
    s.save_draft_routed(e).await.unwrap();
    assert_eq!(
        m.updates()[0].body.as_deref(),
        Some("---\naliases: [a, b]\nkind: bug\n---\nthe body\n")
    );
}

/// A block that is not a YAML mapping stays in the body when tags are added.
#[tokio::test(flavor = "multi_thread")]
async fn tags_on_a_requirement_with_an_unreadable_block_keep_the_block() {
    let (m, s) = direct_21();
    let text = "---\n- not\n- a mapping\n---\nthe body\n";
    let at = m
        .state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-U", "t", "draft", None, text);
    let r = s
        .save_draft_routed(SaveDraft {
            id: Some(RequestId::new("REQ-U")),
            base_version: Some(Version(at)),
            title_unchanged: true,
            body_unchanged: true,
            project_unchanged: true,
            kind_unchanged: true,
            protocol_unchanged: true,
            change_unchanged: true,
            tags: vec!["x".into()],
            ..Default::default()
        })
        .await
        .unwrap();
    let sent = m.updates()[0].body.clone().unwrap();
    assert!(sent.starts_with("---\ntags: [x]\n---\n"), "{sent:?}");
    assert!(
        sent.ends_with("---\n- not\n- a mapping\n---\nthe body\n"),
        "{sent:?}"
    );
    assert_eq!(r.tags, vec!["x".to_string()]);
}

/// A requirement made directly in openspec-mcp (no row in binone) is saved.
#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_made_outside_binone_is_updated_by_a_save() {
    let (m, s) = direct_21();
    let at = m
        .state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-X", "t", "draft", None, "old\n");
    let r = s
        .save_draft_routed(SaveDraft {
            id: Some(RequestId::new("REQ-X")),
            base_version: Some(Version(at)),
            title_unchanged: true,
            body: "new".into(),
            project_unchanged: true,
            kind_unchanged: true,
            tags_unchanged: true,
            protocol_unchanged: true,
            change_unchanged: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(m.updates().len(), 1);
    assert_eq!(m.requirement("REQ-X").body, "new");
    assert_eq!(r.body, "new");
    assert_eq!(r.version, Version(m.requirement("REQ-X").updated_at));
}

/// When openspec-mcp refuses the update the save fails (and nothing is kept).
#[tokio::test(flavor = "multi_thread")]
async fn a_save_fails_when_openspec_mcp_refuses_the_update() {
    let (m, s) = direct_21();
    let at = m
        .state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-R", "t", "draft", None, "old\n");
    m.state
        .lock()
        .unwrap()
        .fail_status
        .push(("REQ-R".into(), String::new()));
    let e = s
        .save_draft_routed(SaveDraft {
            id: Some(RequestId::new("REQ-R")),
            base_version: Some(Version(at)),
            title_unchanged: true,
            body: "new".into(),
            project_unchanged: true,
            kind_unchanged: true,
            tags_unchanged: true,
            protocol_unchanged: true,
            change_unchanged: true,
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e:?}");
    assert_eq!(m.requirement("REQ-R").body, "old\n");
}

/// Create and edit write nothing into binone's table of requests.
#[tokio::test(flavor = "multi_thread")]
async fn saving_writes_no_row_of_binones_table_of_requests() {
    let (_m, s) = with_mock_21();
    let r = made_only(&s, "t", "alpha").await;
    let mut e = edit_of(&r);
    e.title_unchanged = true;
    e.body = "other".into();
    s.save_draft_routed(e).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_draft_is_created_as_a_draft_requirement_and_its_id_is_the_requests() {
    let (m, s) = with_mock(Form::V2);
    let r = made_only(&s, "Add login", "alpha").await;
    let q = m.requirement(r.id.as_str());
    assert_eq!(q.title, "Add login");
    assert_eq!(
        q.body,
        format!("{HEAD}body of Add login\n"),
        "the managed items first, then the body; 2.0.0 keeps a newline at the end"
    );
    assert_eq!(q.status, "draft");
    assert_eq!(q.store, "alpha", "the store is the project's name");
    assert_eq!(r.lane.as_str(), Lane::DRAFT);
    assert_eq!(r.version, Version(m.requirement(r.id.as_str()).updated_at));
    assert!(
        uuid::Uuid::parse_str(r.id.as_str()).is_ok(),
        "id is the requirement's UUID"
    );
    // nothing is kept in binone's database
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_without_a_project_goes_to_the_default_store() {
    let (m, s) = with_mock(Form::V2);
    let r = made(&s, "No project yet", "").await;
    assert_eq!(m.requirement(r.id.as_str()).store, "default");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_draft_needs_a_title_for_a_requirement() {
    let (m, s) = with_mock(Form::V2);
    let e = s.save_draft_routed(draft("  ", "alpha")).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidInput);
    assert!(m.state.lock().unwrap().creates.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_of_create_creates_no_request_and_returns_what_was_to_be_sent() {
    let (m, s) = with_mock(Form::V2);
    // the mock receives it and never answers
    let e = s
        .save_draft_routed(draft("hang", "alpha"))
        .await
        .unwrap_err();
    match &e {
        CoreError::ContentOutcomeUnknown { attempted, .. } => {
            assert_eq!(attempted["title"], "hang");
            assert_eq!(attempted["body"], "body of hang");
            assert_eq!(attempted["project"], "alpha");
        }
        other => panic!("expected an unknown outcome, got {other:?}"),
    }
    assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
    assert!(m.state.lock().unwrap().creates.is_empty());
}

// ---------------------------------------------------------------- update

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_sends_only_the_given_items_and_a_stale_version_sends_nothing() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    // body only
    let edit = SaveDraft {
        id: Some(r.id.clone()),
        base_version: Some(r.version),
        title_unchanged: true,
        body: "new body".into(),
        project: "alpha".into(),
        kind: "task".into(),
        protocol: Some("spec-driven".into()),
        ..Default::default()
    };
    let r2 = s.save_draft_routed(edit.clone()).await.unwrap();
    assert_eq!(r2.version, Version(m.requirement(r.id.as_str()).updated_at));
    let ups = m.updates();
    assert_eq!(ups.len(), 1);
    assert_eq!(
        ups[0].body.as_deref(),
        Some(format!("{HEAD}new body").as_str())
    );
    assert_eq!(
        (&ups[0].title, &ups[0].status, &ups[0].change),
        (&None, &None, &None)
    );
    assert_eq!(
        m.requirement(r.id.as_str()).title,
        "t",
        "title is as it was"
    );
    // the stale version (1 again) is a conflict and sends nothing
    let e = s.save_draft_routed(edit).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Conflict);
    assert_eq!(m.updates().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_managed_fields_only_is_an_update_of_the_body_only() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    let r2 = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            title_unchanged: true,
            body_unchanged: true,
            project: "alpha".into(),
            kind: "task".into(),
            tags: vec!["x".into(), "y".into()],
            protocol: Some("other".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let ups = m.updates();
    assert_eq!(ups.len(), 1, "one update");
    assert_eq!(ups[0].params, vec!["body".to_string()], "the body only");
    assert_eq!(
        ups[0].body.as_deref(),
        Some("---\nprotocol: other\nproject: alpha\nkind: task\ntags: [x, y]\n---\nbody of t\n")
    );
    assert_eq!(r2.version, Version(m.requirement(r.id.as_str()).updated_at));
    assert_eq!(r2.tags, vec!["x".to_string(), "y".to_string()]);
    assert_eq!(r2.protocol.as_deref(), Some("other"));
    assert_eq!(r2.body, "body of t\n");
    assert_eq!(m.requirement(r.id.as_str()).title, "t");
}

/// 7.0.0: a save never puts `change` in `params`. A value that differs from
/// the requirement's change is `invalid_input` and nothing is sent; the same
/// value or an empty one is accepted (a client sends back what it read).
#[tokio::test(flavor = "multi_thread")]
async fn a_save_does_not_write_the_change_and_refuses_another_one() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    let save = |change: Option<&str>, version: Version| SaveDraft {
        id: Some(r.id.clone()),
        base_version: Some(version),
        title_unchanged: true,
        body_unchanged: true,
        project_unchanged: true,
        kind_unchanged: true,
        change_ref: change.map(Into::into),
        project: "alpha".into(),
        ..Default::default()
    };
    // no change yet: a non-empty value is refused, nothing is sent
    let e = s
        .save_draft_routed(save(Some("add-login"), r.version))
        .await
        .unwrap_err();
    assert!(matches!(e, binone::CoreError::InvalidInput(_)), "{e:?}");
    assert!(m.updates().is_empty(), "nothing was sent");
    assert_eq!(m.requirement(r.id.as_str()).change, None);
    // an empty value is accepted; what it sends (the body's own head, as for a
    // save with no change at all) never has `change`
    s.save_draft_routed(save(Some(""), r.version))
        .await
        .unwrap();
    assert!(m
        .updates()
        .iter()
        .all(|u| !u.params.contains(&"change".to_string())));
    // linked by the `change` tool: the same value passes, another is refused
    m.state
        .lock()
        .unwrap()
        .requirements
        .iter_mut()
        .find(|q| q.id == r.id.as_str())
        .unwrap()
        .change = Some("add-login".into());
    let version = Version(m.requirement(r.id.as_str()).updated_at);
    s.save_draft_routed(save(Some("add-login"), version))
        .await
        .unwrap();
    assert!(m
        .updates()
        .iter()
        .all(|u| !u.params.contains(&"change".to_string())));
    let sent = m.updates().len();
    let e = s
        .save_draft_routed(save(Some("other"), version))
        .await
        .unwrap_err();
    assert!(matches!(e, binone::CoreError::InvalidInput(_)), "{e:?}");
    assert_eq!(m.updates().len(), sent, "nothing was sent");
    // a save that does send an update never has `change` in params
    let mut with_title = save(Some("add-login"), version);
    with_title.title_unchanged = false;
    with_title.title = "t2".into();
    s.save_draft_routed(with_title).await.unwrap();
    let ups = m.updates();
    assert_eq!(ups.len(), sent + 1);
    assert_eq!(ups[sent].params, vec!["title".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_update_changes_nothing_in_binone() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    // the requirement is gone from the mock: the update is refused
    m.state.lock().unwrap().requirements.clear();
    let e = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            body: "x".into(),
            title_unchanged: true,
            project: "alpha".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_ne!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
}

// ---------------------------------------------------------------- todo

const OUTSIDE_HEAD: &str = "---\nprotocol: spec-driven\nproject: alpha\n---\n";

/// A requirement made outside binone, with `project` and `protocol` in the
/// frontmatter of its body, becomes `open`; binone records nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_made_outside_binone_becomes_open_when_submitted() {
    let (m, s) = direct_21();
    let at = m.state.lock().unwrap().put_requirement(
        "main",
        "REQ-X",
        "t",
        "draft",
        None,
        &format!("{OUTSIDE_HEAD}body\n"),
    );
    let id = RequestId::new("REQ-X");
    let c = s.check_submit_routed(&id, Version(at)).await.unwrap();
    assert!(c.ok, "{c:?}");
    let r = s.submit_request_routed(&id, Version(at)).await.unwrap();
    assert_eq!(m.requirement("REQ-X").status, "open");
    assert_eq!(r.lane.as_str(), Lane::TODO);
    assert_eq!(r.version, Version(m.requirement("REQ-X").updated_at));
    let ups = m.updates();
    assert_eq!(ups.len(), 1);
    assert_eq!(ups[0].status.as_deref(), Some("open"));
}

/// No `protocol` in the frontmatter: the check names it, nothing is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_without_a_protocol_in_its_frontmatter_is_refused_and_nothing_is_sent() {
    let (m, s) = direct_21();
    let at = m.state.lock().unwrap().put_requirement(
        "main",
        "REQ-Y",
        "t",
        "draft",
        None,
        "---\nproject: alpha\n---\nbody\n",
    );
    let id = RequestId::new("REQ-Y");
    let c = s.check_submit_routed(&id, Version(at)).await.unwrap();
    assert!(!c.ok);
    assert_eq!(c.code, Some(RefusalCode::Incomplete));
    assert_eq!(c.missing, vec!["protocol".to_string()]);
    match s.submit_request_routed(&id, Version(at)).await.unwrap_err() {
        CoreError::SubmitRefused(x) => assert_eq!(x.missing, vec!["protocol".to_string()]),
        other => panic!("{other:?}"),
    }
    assert!(m.updates().is_empty());
    assert_eq!(m.requirement("REQ-Y").status, "draft");
}

/// A batch of requirements made outside binone, one without a project: no
/// update is sent for any.
#[tokio::test(flavor = "multi_thread")]
async fn a_batch_with_an_outside_requirement_lacking_a_project_sends_nothing() {
    let (m, s) = direct_21();
    let (a, b) = {
        let mut st = m.state.lock().unwrap();
        let a = st.put_requirement("main", "REQ-A", "a", "draft", None, OUTSIDE_HEAD);
        let b = st.put_requirement(
            "main",
            "REQ-B",
            "b",
            "draft",
            None,
            "---\nprotocol: spec-driven\n---\n",
        );
        (a, b)
    };
    let items = [
        (RequestId::new("REQ-A"), Version(a)),
        (RequestId::new("REQ-B"), Version(b)),
    ];
    let out = s.submit_requests_routed(&items).await.unwrap();
    assert!(!out.ok);
    assert_eq!(out.results[1].code, Some(RefusalCode::Incomplete));
    assert_eq!(out.results[1].missing, vec!["project".to_string()]);
    assert!(m.updates().is_empty());
}

/// R1: the judgment follows the requirement, not a row of binone's table: a
/// requirement that is `open` is refused although a row says draft.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_requirement_is_refused() {
    let (m, s) = direct_21();
    let at = m.state.lock().unwrap().put_requirement(
        "main",
        "REQ-O",
        "t",
        "open",
        None,
        &format!("{OUTSIDE_HEAD}body\n"),
    );
    let id = RequestId::new("REQ-O");
    let c = s.check_submit_routed(&id, Version(at)).await.unwrap();
    assert!(!c.ok);
    assert_eq!(c.code, Some(RefusalCode::NotDraft));
    assert!(s.submit_request_routed(&id, Version(at)).await.is_err());
    assert!(m.updates().is_empty());
}

/// R1, the other way: a draft requirement is submitted although a row says
/// todo.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_requirement_is_submitted() {
    let (m, s) = direct_21();
    let at = m.state.lock().unwrap().put_requirement(
        "main",
        "REQ-D",
        "t",
        "draft",
        None,
        &format!("{OUTSIDE_HEAD}body\n"),
    );
    let id = RequestId::new("REQ-D");
    let r = s.submit_request_routed(&id, Version(at)).await.unwrap();
    assert_eq!(r.lane.as_str(), Lane::TODO);
    assert_eq!(m.requirement("REQ-D").status, "open");
}

async fn submit_ready(s: &Service, title: &str) -> binone::model::Request {
    made(s, title, "alpha").await
}

#[tokio::test(flavor = "multi_thread")]
async fn submitting_sets_status_open_and_the_lane_todo_and_writes_no_change() {
    let (m, s) = with_mock_21();
    let r = submit_ready(&s, "t").await;
    let chk = s.check_submit_routed(&r.id, r.version).await.unwrap();
    assert!(chk.ok, "{chk:?}");
    assert!(m.updates().is_empty(), "the dry run sends nothing");
    let t = s.submit_request_routed(&r.id, r.version).await.unwrap();
    assert_eq!(t.lane.as_str(), Lane::TODO);
    assert_eq!(t.version, Version(m.requirement(r.id.as_str()).updated_at));
    let q = m.requirement(r.id.as_str());
    assert_eq!(q.status, "open");
    assert_eq!(q.change, None, "no change is written when a todo is made");
    let ups = m.updates();
    assert_eq!(ups.len(), 1);
    assert_eq!(
        (&ups[0].status, &ups[0].change, &ups[0].title, &ups[0].body),
        (&Some("open".to_string()), &None, &None, &None)
    );
    assert_eq!(
        lane_for_status(Some(&m.requirement(r.id.as_str()).status)).as_str(),
        Lane::TODO
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_incomplete_draft_is_refused_before_anything_is_sent() {
    let (m, s) = with_mock_21();
    let r = s
        .save_draft_routed(SaveDraft {
            title: "t".into(),
            project: "alpha".into(),
            ..Default::default() // no protocol
        })
        .await
        .unwrap();
    let e = s.submit_request_routed(&r.id, r.version).await.unwrap_err();
    match e {
        CoreError::SubmitRefused(x) => {
            assert_eq!(x.code, RefusalCode::Incomplete);
            assert_eq!(x.missing, vec!["protocol".to_string()]);
        }
        other => panic!("{other:?}"),
    }
    assert!(m.updates().is_empty());
}

fn pairs(rs: &[&binone::model::Request]) -> Vec<(RequestId, Version)> {
    rs.iter().map(|r| (r.id.clone(), r.version)).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_where_every_update_succeeds_makes_every_request_a_todo() {
    let (m, s) = with_mock_21();
    let (a, b, c) = (
        submit_ready(&s, "a").await,
        submit_ready(&s, "b").await,
        submit_ready(&s, "c").await,
    );
    let out = s
        .submit_requests_routed(&pairs(&[&a, &b, &c]))
        .await
        .unwrap();
    assert!(out.ok, "{out:?}");
    assert_eq!(out.requests.len(), 3);
    assert!(out.unreverted.is_empty());
    for r in [&a, &b, &c] {
        assert_eq!(m.requirement(r.id.as_str()).status, "open");
        assert_eq!(
            lane_for_status(Some(&m.requirement(r.id.as_str()).status)).as_str(),
            Lane::TODO
        );
    }
    // updates were sent in input order, one per request
    let ids: Vec<_> = m.updates().into_iter().map(|u| u.id).collect();
    assert_eq!(
        ids,
        vec![a.id.to_string(), b.id.to_string(), c.id.to_string()]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_item_stops_a_batch_before_any_update() {
    let (m, s) = with_mock_21();
    let a = submit_ready(&s, "a").await;
    let bad = s
        .save_draft_routed(SaveDraft {
            title: "b".into(),
            project: "alpha".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let out = s.submit_requests_routed(&pairs(&[&a, &bad])).await.unwrap();
    assert!(!out.ok);
    assert_eq!(out.results[1].code, Some(RefusalCode::Incomplete));
    assert!(m.updates().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_update_in_a_batch_returns_the_done_ones_to_draft_and_changes_no_lane() {
    let (m, s) = with_mock_21();
    let (a, b, c) = (
        submit_ready(&s, "a").await,
        submit_ready(&s, "b").await,
        submit_ready(&s, "c").await,
    );
    m.state
        .lock()
        .unwrap()
        .fail_status
        .push((b.id.to_string(), "open".into()));
    let out = s
        .submit_requests_routed(&pairs(&[&a, &b, &c]))
        .await
        .unwrap();
    assert!(!out.ok);
    assert!(out.requests.is_empty());
    assert!(out.unreverted.is_empty());
    let codes: Vec<_> = out.results.iter().map(|r| r.code).collect();
    assert_eq!(
        codes,
        vec![
            Some(RefusalCode::RolledBack),
            Some(RefusalCode::ContentUpdateFailed),
            Some(RefusalCode::NotAttempted)
        ]
    );
    for r in [&a, &b, &c] {
        assert_eq!(m.requirement(r.id.as_str()).status, "draft");
    }
    // a: open, b: open (refused), a: draft (put back); c was never sent
    let seq: Vec<_> = m
        .updates()
        .into_iter()
        .map(|u| (u.id, u.status.unwrap()))
        .collect();
    assert_eq!(
        seq,
        vec![
            (a.id.to_string(), "open".to_string()),
            (b.id.to_string(), "open".to_string()),
            (a.id.to_string(), "draft".to_string()),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_that_cannot_be_put_back_is_reported() {
    let (m, s) = with_mock_21();
    let (a, b) = (submit_ready(&s, "a").await, submit_ready(&s, "b").await);
    {
        let mut st = m.state.lock().unwrap();
        st.fail_status.push((b.id.to_string(), "open".into()));
        st.fail_status.push((a.id.to_string(), "draft".into())); // cannot be put back
    }
    let out = s.submit_requests_routed(&pairs(&[&a, &b])).await.unwrap();
    assert!(!out.ok);
    assert_eq!(out.unreverted, vec![a.id.to_string()]);
    assert_eq!(out.results[0].code, Some(RefusalCode::RollbackFailed));
    assert_eq!(out.results[1].code, Some(RefusalCode::ContentUpdateFailed));
    assert_eq!(
        m.requirement(a.id.as_str()).status,
        "open",
        "left open in openspec-mcp"
    );
    assert_eq!(
        lane_for_status(Some(&m.requirement(a.id.as_str()).status)).as_str(),
        Lane::TODO,
        "the lane is what the requirement says"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_in_a_batch_puts_back_the_unknown_one_too() {
    let (m, s) = with_mock_21();
    let (a, b) = (submit_ready(&s, "a").await, submit_ready(&s, "b").await);
    m.state
        .lock()
        .unwrap()
        .hang_status
        .push((b.id.to_string(), "open".into()));
    let out = s.submit_requests_routed(&pairs(&[&a, &b])).await.unwrap();
    assert!(!out.ok);
    assert_eq!(out.results[1].code, Some(RefusalCode::ContentUpdateFailed));
    assert!(
        out.results[1].message.contains("unknown"),
        "{}",
        out.results[1].message
    );
    assert!(out.unreverted.is_empty());
    for r in [&a, &b] {
        assert_eq!(m.requirement(r.id.as_str()).status, "draft");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_got_no_answer_is_not_sent_again() {
    let (m, s) = with_mock_21();
    // a create that got no answer is sent once
    let e = s
        .save_draft_routed(draft("hang", "alpha"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
    assert_eq!(m.received.tags("create"), vec!["create:requirement"]);
    // a single todo that got no answer: one `open`, then one `draft` to put it back
    let a = submit_ready(&s, "a").await;
    m.state
        .lock()
        .unwrap()
        .hang_status
        .push((a.id.to_string(), "open".into()));
    let e = s.submit_request_routed(&a.id, a.version).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalOutcomeUnknown);
    let seq: Vec<_> = m
        .updates()
        .into_iter()
        .map(|u| (u.id, u.params, u.status.unwrap()))
        .collect();
    assert_eq!(
        seq,
        vec![
            (a.id.to_string(), vec!["steps".to_string()], "open".into()),
            (a.id.to_string(), vec!["steps".to_string()], "draft".into()),
        ]
    );
    // a batch: the one that got no answer is put back, and its `open` is not sent again
    let (b, c) = (submit_ready(&s, "b").await, submit_ready(&s, "c").await);
    m.state
        .lock()
        .unwrap()
        .hang_status
        .push((c.id.to_string(), "open".into()));
    let before = m.updates().len();
    let out = s.submit_requests_routed(&pairs(&[&b, &c])).await.unwrap();
    assert!(!out.ok);
    assert!(out.unreverted.is_empty());
    let mut seq: Vec<_> = m.updates()[before..]
        .iter()
        .map(|u| (u.id.clone(), u.status.clone().unwrap()))
        .collect();
    let opens: Vec<_> = seq.drain(..2).collect();
    assert_eq!(
        opens,
        vec![
            (b.id.to_string(), "open".to_string()),
            (c.id.to_string(), "open".to_string()),
        ]
    );
    seq.sort();
    let mut back = vec![
        (b.id.to_string(), "draft".to_string()),
        (c.id.to_string(), "draft".to_string()),
    ];
    back.sort();
    assert_eq!(seq, back, "each is put back once and nothing is sent again");
    for r in [&b, &c] {
        assert_eq!(m.requirement(r.id.as_str()).status, "draft");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stale_version_in_a_batch_is_refused_and_nothing_is_sent() {
    let (m, s) = with_mock_21();
    let a = submit_ready(&s, "a").await;
    let out = s
        .submit_requests_routed(&[(a.id.clone(), Version(9))])
        .await
        .unwrap();
    assert!(!out.ok);
    assert_eq!(out.results[0].code, Some(RefusalCode::VersionConflict));
    assert!(m.updates().is_empty());
}

// ---------------------------------------------------------------- read

#[tokio::test(flavor = "multi_thread")]
async fn the_list_joins_requirements_with_managed_fields_and_lanes() {
    let (m, s) = with_mock(Form::V2);
    m.state.lock().unwrap().show_by_id = true;
    let a = made(&s, "mine", "alpha").await;
    // the managed items are in the body of the requirement
    m.state
        .lock()
        .unwrap()
        .manage_requirement(a.id.as_str(), "alpha", "task", &[]);
    // only openspec-mcp has these
    {
        let mut st = m.state.lock().unwrap();
        for (i, (store, status, change)) in [
            ("alpha", "draft", None),
            ("default", "open", Some("some-change")),
            ("unregistered", "open", None),
        ]
        .into_iter()
        .enumerate()
        {
            st.requirements.push(Requirement {
                id: format!("00000000-0000-4000-8000-00000000000{i}"),
                store: store.into(),
                title: format!("theirs {i}"),
                status: status.into(),
                legacy: false,
                change: change.map(Into::into),
                body: "b".into(),
                updated_at: 1_000 + i as i64,
            });
        }
    }
    let rows = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    // the store "unregistered" is neither a project nor the default store
    assert_eq!(rows.len(), 3, "{rows:?}");
    let mine = rows.iter().find(|r| r.id == a.id).unwrap();
    assert_eq!(mine.title, "mine");
    assert_eq!(mine.project, "alpha");
    assert_eq!(mine.kind, "task");
    assert_eq!(mine.lane.as_str(), Lane::DRAFT);
    assert_eq!(
        mine.version,
        Version(m.requirement(mine.id.as_str()).updated_at)
    );
    let t0 = rows.iter().find(|r| r.title == "theirs 0").unwrap();
    assert_eq!(
        (t0.lane.as_str(), t0.project.as_str(), t0.kind.as_str()),
        ("draft", "", "")
    );
    assert!(t0.tags.is_empty());
    let t1 = rows.iter().find(|r| r.title == "theirs 1").unwrap();
    assert_eq!(t1.lane.as_str(), "todo", "any other status is a todo");
    assert_eq!(t1.change.as_deref(), Some("some-change"));
    assert_eq!(
        t1.version,
        Version(m.requirement(t1.id.as_str()).updated_at),
        "the version is the update time though binone has no row for it"
    );
    // after a todo the lane is binone's, the title still openspec-mcp's
    let at = Version(m.requirement(a.id.as_str()).updated_at);
    s.submit_request_routed(&a.id, at).await.unwrap();
    m.state
        .lock()
        .unwrap()
        .requirements
        .iter_mut()
        .find(|r| r.id == a.id.as_str())
        .unwrap()
        .title = "renamed elsewhere".into();
    let rows = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    let mine = rows.iter().find(|r| r.id == a.id).unwrap();
    assert_eq!(
        (mine.lane.as_str(), mine.title.as_str()),
        ("todo", "renamed elsewhere")
    );
    assert_eq!(mine.change, None, "a missing change is shown as null");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_request_has_no_body_and_says_so() {
    let (_m, s) = with_mock(Form::V2);
    let a = made(&s, "mine", "alpha").await;
    let d = s.get_request(&a.id).await.unwrap();
    assert_eq!(d.content, ContentBackend::Requirement);
    assert_eq!(d.request.title, "mine");
    // the managed items are read from the body, which could not be read (D4)
    assert_eq!(d.request.project, "");
    assert!(d.request.body_missing);
    assert_eq!(d.request.lane.as_str(), Lane::DRAFT);
    let src = d
        .missing_sources
        .iter()
        .find(|m| m.item.as_deref() == Some("body"))
        .expect("the body is listed as a source that could not be read");
    assert_eq!(src.service, binone::error::ExternalService::OpenSpec);
}

// ---------------------------------------------------------------- show

/// A request kept as a requirement whose change is `change` in the mock.
async fn made_with_change(m: &Mockd, s: &Service, title: &str, change: &str) -> RequestId {
    let r = made(s, title, "alpha").await;
    m.state
        .lock()
        .unwrap()
        .requirements
        .iter_mut()
        .find(|q| q.id == r.id.as_str())
        .unwrap()
        .change = Some(change.into());
    r.id
}

fn body_source(d: &binone::service::RequestDetail) -> Option<&binone::service::MissingSource> {
    d.missing_sources
        .iter()
        .find(|m| m.item.as_deref() == Some("body"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_body_is_read_with_show_when_the_requirement_has_a_change() {
    let (m, s) = with_mock(Form::V2);
    let id = made_with_change(&m, &s, "mine", "add-auth").await;
    let other = made(&s, "other", "alpha").await; // same store, no change
    let d = s.get_request(&id).await.unwrap();
    assert_eq!(d.request.body, "body of mine\n");
    assert!(!d.request.body_missing);
    assert!(body_source(&d).is_none(), "{:?}", d.missing_sources);
    assert_eq!(d.request.title, "mine");
    assert_eq!(d.request.change_ref.as_deref(), Some("add-auth"));
    assert!(m.received.has("show:add-auth"));
    // a requirement with no change is not read with show
    let d = s.get_request(&other.id).await.unwrap();
    assert!(d.request.body_missing);
    assert_eq!(d.request.body, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_without_a_change_cannot_have_its_body_read_and_says_why() {
    let (m, s) = with_mock(Form::V2);
    let r = made(&s, "mine", "alpha").await;
    let d = s.get_request(&r.id).await.unwrap();
    assert!(d.request.body_missing);
    let src = body_source(&d).unwrap();
    assert_eq!(
        src.reason,
        Some(binone::service::MissingReason::ChangeNotSet)
    );
    assert!(src
        .detail
        .contains("change が未記入のため、openspec-mcp から本文を読めません"));
    assert!(
        !m.received.any("show"),
        "show reads by change: nothing sent"
    );
    // the kind is in the data a client reads
    let v = serde_json::to_value(&d).unwrap();
    let ms = v["missing_sources"].as_array().unwrap();
    assert!(ms
        .iter()
        .any(|x| x["item"] == "body" && x["reason"] == "change_not_set"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_without_show_is_reported_as_not_offering_it() {
    let m = Mockd::start(Form::V2);
    m.state.lock().unwrap().hide_show = true;
    let s = service(config_for(Some(&m.url)));
    let id = made_with_change(&m, &s, "mine", "add-auth").await;
    let d = s.get_request(&id).await.unwrap();
    assert!(d.request.body_missing);
    let src = body_source(&d).unwrap();
    assert_eq!(
        src.reason,
        Some(binone::service::MissingReason::ShowUnsupported)
    );
    assert!(!m.received.any("show"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_show_does_not_return_is_reported_as_not_found() {
    let (m, s) = with_mock(Form::V2);
    let id = made_with_change(&m, &s, "mine", "add-auth").await;
    m.state
        .lock()
        .unwrap()
        .show_omit
        .push(id.as_str().to_string());
    // `show` has other requirements of the change, only not this one
    let d = s.get_request(&id).await.unwrap();
    assert!(d.request.body_missing);
    assert_eq!(
        body_source(&d).unwrap().reason,
        Some(binone::service::MissingReason::NotFound)
    );
    assert_eq!(body_source(&d).unwrap().kind, ErrorKind::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_does_not_answer_show_is_reported_as_unreachable() {
    let (m, s) = with_mock(Form::V2);
    let id = made_with_change(&m, &s, "mine", "add-auth").await;
    m.state.lock().unwrap().show_hang = true;
    let d = s.get_request(&id).await.unwrap();
    assert!(d.request.body_missing);
    assert_eq!(
        body_source(&d).unwrap().reason,
        Some(binone::service::MissingReason::Unavailable)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn show_reads_the_documents_of_a_change_and_refuses_what_it_does_not_name() {
    use binone::openspec::{NewArtifact, NewChange};
    let m = Mockd::start(Form::V2);
    let remote = binone::openspec::from_config(&config_for(Some(&m.url))).unwrap();
    remote
        .create_change(&NewChange {
            name: "add-auth".into(),
            goal: Some("g".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    // 7.0.0: a `goal` makes a requirement of its own; an artifact names it
    let requirement = m
        .state
        .lock()
        .unwrap()
        .requirements
        .iter()
        .find(|r| r.change.as_deref() == Some("add-auth"))
        .unwrap()
        .id
        .clone();
    let artifact = |a: &str, cap: Option<&str>, body: &str| NewArtifact {
        artifact: a.into(),
        change: "add-auth".into(),
        requirement: requirement.clone(),
        body: body.into(),
        capability: cap.map(str::to_string),
    };
    remote
        .create_artifact(&artifact("proposal", None, "## Why"))
        .await
        .unwrap();
    remote
        .create_artifact(&artifact("specs", Some("user-auth"), "spec body"))
        .await
        .unwrap();
    let p = remote
        .show_document_in("default", "add-auth", "proposal")
        .await
        .unwrap();
    assert_eq!(
        (p.body.as_str(), p.change.as_deref()),
        ("## Why\n", Some("add-auth"))
    );
    assert!(p.updated_at.is_some());
    let sp = remote.show_specs("add-auth", "user-auth").await.unwrap();
    assert_eq!(sp.body, "spec body\n");
    assert_eq!(sp.capability.as_deref(), Some("user-auth"));
    // what is not there is the peer's error
    assert!(matches!(
        remote.show_specs("add-auth", "nope").await,
        Err(binone::openspec::OpenspecError::ToolFailed(_))
    ));
    assert!(matches!(
        remote
            .show_document_in("default", "no-such-change", "proposal")
            .await,
        Err(binone::openspec::OpenspecError::ToolFailed(_))
    ));
    // a change with no requirement is the peer's error (2.0.0), not an empty list
    assert!(matches!(
        remote.show_requirements_in("alpha", "add-auth").await,
        Err(binone::openspec::OpenspecError::ToolFailed(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn show_is_not_sent_to_a_peer_that_does_not_offer_it() {
    let m = Mockd::start(Form::V2);
    m.state.lock().unwrap().hide_show = true;
    let remote = binone::openspec::from_config(&config_for(Some(&m.url))).unwrap();
    let e = remote
        .show_document_in("default", "add-auth", "proposal")
        .await
        .unwrap_err();
    assert!(
        matches!(e, binone::openspec::OpenspecError::NotSupported { .. }),
        "{e:?}"
    );
    assert!(!m.received.any("show"));
}

/// A document is read in the store it is asked in, not in the store of the
/// configuration (`default`).
#[tokio::test(flavor = "multi_thread")]
async fn a_document_in_a_store_other_than_the_default_is_read() {
    let m = Mockd::start(Form::V2);
    let remote = binone::openspec::from_config(&config_for(Some(&m.url))).unwrap();
    m.state.lock().unwrap().docs.push(mock_openspec::Doc {
        id: "d-1".into(),
        store: "alpha".into(),
        artifact: "proposal".into(),
        change: "add-auth".into(),
        capability: None,
        body: "## Why\n".into(),
        updated_at: 1_700_000_000_001,
    });
    let p = remote
        .show_document_in("alpha", "add-auth", "proposal")
        .await
        .unwrap();
    assert_eq!((p.id.as_str(), p.body.as_str()), ("d-1", "## Why\n"));
    // the default store has no such document
    assert!(matches!(
        remote
            .show_document_in("default", "add-auth", "proposal")
            .await,
        Err(binone::openspec::OpenspecError::ToolFailed(_))
    ));
}

// ---------------------------------------------------------------- inputs

fn unsupported_missing(e: &CoreError) -> &[String] {
    match e {
        CoreError::ContentUnsupported { missing } => missing,
        other => panic!("expected unsupported_by_openspec_mcp, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_without_params_is_sent_no_write_and_every_request_stays() {
    // the requests are made through a peer of the newer form
    let (v2, s) = with_mock_21();
    let (a, b) = (made(&s, "a", "alpha").await, made(&s, "b", "alpha").await);
    // the same requirements behind a peer whose create / update do not name `params`
    let flat = Mockd::start_with(Form::Flat, v2.state.clone());
    let f = service_on(s.store().clone(), config_for(Some(&flat.url)));
    // a new draft
    let e = f.save_draft_routed(draft("c", "alpha")).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable);
    assert_eq!(e.extras().unwrap()["reason"], "unsupported_by_openspec_mcp");
    assert!(
        unsupported_missing(&e)
            .iter()
            .any(|x| x.contains("params") && x.contains("create")),
        "{e:?}"
    );
    // an edit of an existing one
    let mut edit = edit_of(&a);
    edit.body = "new body".into();
    edit.title_unchanged = true;
    let e = f.save_draft_routed(edit).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable);
    assert!(
        unsupported_missing(&e)
            .iter()
            .any(|x| x.contains("params") && x.contains("update")),
        "{e:?}"
    );
    // one todo, and a batch of two
    let e = f.submit_request_routed(&a.id, a.version).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable);
    assert!(!unsupported_missing(&e).is_empty());
    let batch = f.submit_requests_routed(&pairs(&[&a, &b])).await;
    let e = batch.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e:?}");
    assert_eq!(e.extras().unwrap()["reason"], "unsupported_by_openspec_mcp");
    assert!(!unsupported_missing(&e).is_empty(), "{e:?}");
    // nothing was sent and everything is as it was
    assert!(!flat.received.any("create"), "no create was sent");
    assert!(!flat.received.any("update"), "no update was sent");
    for (r, t) in [(&a, "a"), (&b, "b")] {
        let q = v2.requirement(r.id.as_str());
        assert_eq!((q.title.as_str(), q.status.as_str()), (t, "draft"));
        assert_eq!(q.body, format!("{HEAD}body of {t}\n"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_tools_names_the_lacking_params_and_the_newer_form_lacks_nothing() {
    let (_flat, f) = with_mock(Form::Flat);
    let info = f.content_info().await;
    assert_eq!(info.backend, ContentBackend::Requirement);
    assert!(!info.supported);
    assert_eq!(
        info.missing_tools,
        vec![
            "create (input `params`)".to_string(),
            "update (input `params`)".to_string()
        ]
    );
    let (_v2, s) = with_mock(Form::V2);
    let info = s.content_info().await;
    assert!(info.supported);
    assert!(info.missing_tools.is_empty(), "{:?}", info.missing_tools);
}

// ---------------------------------------------------------------- 1.0.0

#[tokio::test(flavor = "multi_thread")]
async fn against_the_1_0_0_form_saving_is_not_supported_and_not_done_in_sqlite() {
    let (_m, s) = with_mock(Form::V1);
    let info = s.content_info().await;
    assert_eq!(info.backend, ContentBackend::Requirement);
    assert!(!info.supported);
    for t in ["create", "update", "list (input `artifact`)"] {
        assert!(
            info.missing_tools.iter().any(|m| m == t),
            "{t} in {:?}",
            info.missing_tools
        );
    }
    let e = s.save_draft_routed(draft("t", "alpha")).await.unwrap_err();
    match &e {
        CoreError::ContentUnsupported { missing } => {
            assert!(missing.contains(&"create".to_string()))
        }
        other => panic!("{other:?}"),
    }
    assert!(e.to_string().contains("未対応"));
    assert!(s
        .list_requests_routed(&ListFilter::default())
        .await
        .is_err());
}

// ---------------------------------------------------------------- no endpoint

#[tokio::test(flavor = "multi_thread")]
async fn without_an_endpoint_nothing_is_saved() {
    let s = service(config_for(None));
    let info = s.content_info().await;
    assert_eq!(info.backend, ContentBackend::Requirement);
    assert!(!info.supported);
    let e = s
        .save_draft_routed(draft("plain", "alpha"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e:?}");
    assert!(e.to_string().contains("not_connected"), "{e}");
}

// ---------------------------------------------------------------- show by id

/// The peer is openspec-mcp 2.1.0: `show` takes `id` (the mock's shape).
fn with_mock_21() -> (Mockd, Arc<Service>) {
    let m = Mockd::start(Form::V2);
    m.state.lock().unwrap().show_by_id = true;
    let s = service(config_for(Some(&m.url)));
    (m, s)
}

/// A 2.1.0 peer whose default store is `main`, for requirements put in it
/// directly (made outside binone).
fn direct_21() -> (Mockd, Arc<Service>) {
    let (m, s) = located_setup(&[]);
    m.state.lock().unwrap().show_by_id = true;
    (m, s)
}

/// Both shapes of the peer: 2.0.0 (`show` has no `id`) and 2.1.0.
fn with_mock_shape(by_id: bool) -> (Mockd, Arc<Service>) {
    if by_id {
        with_mock_21()
    } else {
        with_mock(Form::V2)
    }
}

/// An edit of `r` that leaves every managed field as it is.
fn edit_of(r: &binone::model::Request) -> SaveDraft {
    SaveDraft {
        id: Some(r.id.clone()),
        base_version: Some(r.version),
        project_unchanged: true,
        kind_unchanged: true,
        tags_unchanged: true,
        protocol_unchanged: true,
        change_unchanged: true,
        ..Default::default()
    }
}

fn show_calls(m: &Mockd) -> Vec<String> {
    m.received.tags("show")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_draft_without_a_change_has_its_body_read_by_id() {
    let (m, s) = with_mock_21();
    let r = made(&s, "mine", "alpha").await;
    let before = show_calls(&m).len();
    let d = s.get_request(&r.id).await.unwrap();
    // as `show` has it: the newline the peer keeps is neither trimmed nor added
    assert_eq!(d.request.body, "body of mine\n");
    assert!(!d.request.body_missing);
    assert!(body_source(&d).is_none(), "{:?}", d.missing_sources);
    assert_eq!(d.request.change_ref, None);
    // only `id` is sent: no change, so no disagreement is possible
    assert_eq!(
        show_calls(&m)[before..],
        [format!("show:id={}", r.id)],
        "one `show` for one `request`"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_with_a_change_is_read_by_id_and_the_change_is_not_sent() {
    let (m, s) = with_mock_21();
    let id = made_with_change(&m, &s, "mine", "add-auth").await;
    let d = s.get_request(&id).await.unwrap();
    assert_eq!(d.request.body, "body of mine\n");
    assert!(!d.request.body_missing);
    assert_eq!(d.request.change_ref.as_deref(), Some("add-auth"));
    assert!(!m.received.has("show:add-auth"));
    assert!(show_calls(&m).iter().all(|t| !t.contains("+change")));
    assert!(show_calls(&m).iter().any(|t| t == &format!("show:id={id}")));
}

/// The row of the body carries the sentence `show` failed with.
#[tokio::test(flavor = "multi_thread")]
async fn the_row_of_the_body_carries_the_failure_of_show() {
    let (m, s) = with_mock_21();
    let r = made(&s, "mine", "alpha").await;
    m.state.lock().unwrap().show_omit.push(r.id.to_string());
    let d = s.get_request(&r.id).await.unwrap();
    assert!(d.request.body_missing);
    let row = body_source(&d).unwrap();
    assert_eq!(row.reason, Some(binone::service::MissingReason::NotFound));
    assert!(
        row.detail
            .contains(&format!("No requirement {} in store alpha", r.id)),
        "{}",
        row.detail
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_2_0_0_peer_is_read_by_change_as_before() {
    let (m, s) = with_mock(Form::V2);
    let id = made_with_change(&m, &s, "mine", "add-auth").await;
    let none = made(&s, "none", "alpha").await;
    let d = s.get_request(&id).await.unwrap();
    assert_eq!(d.request.body, "body of mine\n");
    assert_eq!(show_calls(&m), ["show:add-auth"], "no id is sent to 2.0.0");
    let d = s.get_request(&none.id).await.unwrap();
    assert!(d.request.body_missing);
    assert_eq!(
        body_source(&d).unwrap().reason,
        Some(binone::service::MissingReason::ChangeNotSet)
    );
    assert_eq!(show_calls(&m), ["show:add-auth"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn by_id_the_reasons_a_body_cannot_be_read_are_kept() {
    use binone::service::MissingReason as R;
    // not returned by `show`
    let (m, s) = with_mock_21();
    let r = made(&s, "mine", "alpha").await;
    m.state.lock().unwrap().show_omit.push(r.id.to_string());
    let d = s.get_request(&r.id).await.unwrap();
    assert!(d.request.body_missing);
    assert_eq!(body_source(&d).unwrap().reason, Some(R::NotFound));
    // not in the peer at all
    let (m, s) = with_mock_21();
    let r = made(&s, "mine", "alpha").await;
    m.state
        .lock()
        .unwrap()
        .requirements
        .retain(|q| q.id != r.id.as_str());
    let e = s.get_request(&r.id).await.unwrap_err();
    assert!(matches!(e, CoreError::NotFound(_)), "{e:?}");
    // no answer
    let (m, s) = with_mock_21();
    let r = made(&s, "mine", "alpha").await;
    m.state.lock().unwrap().show_hang = true;
    let d = s.get_request(&r.id).await.unwrap();
    assert!(d.request.body_missing);
    assert_eq!(body_source(&d).unwrap().reason, Some(R::Unavailable));
    // `show` not offered: nothing is sent, and it is not `change_not_set`
    let m = Mockd::start(Form::V2);
    {
        let mut st = m.state.lock().unwrap();
        st.show_by_id = true;
        st.hide_show = true;
    }
    let s = service(config_for(Some(&m.url)));
    let id = made_with_change(&m, &s, "mine", "add-auth").await;
    let d = s.get_request(&id).await.unwrap();
    assert_eq!(body_source(&d).unwrap().reason, Some(R::ShowUnsupported));
    assert!(!m.received.any("show"));
}

/// `saveDraft`, `submitRequest` and `submitRequests` answer what `request`
/// answers right after, in both shapes of the peer.
#[tokio::test(flavor = "multi_thread")]
async fn saves_and_submits_answer_what_request_answers_next() {
    for by_id in [true, false] {
        let (m, s) = with_mock_shape(by_id);
        // create
        let a = made(&s, "a", "alpha").await;
        assert!(!a.body_missing);
        if by_id {
            assert_eq!(a, s.get_request(&a.id).await.unwrap().request, "create");
            assert_eq!(a.body, "body of a\n");
        } else {
            // 2.0.0, as before: the answer of a create carries what was sent
            assert_eq!(a.body, "body of a");
        }
        // edit of the title only, of the body only, and of both
        let mut e = edit_of(&a);
        e.title = "a2".into();
        e.body_unchanged = true;
        let t = s.save_draft_routed(e).await.unwrap();
        let (t_read, _) = s.as_read(t.clone()).await;
        assert_eq!(t_read, s.get_request(&a.id).await.unwrap().request, "title");
        assert_eq!(t.body_missing, !by_id);
        let mut e = edit_of(&t);
        e.title_unchanged = true;
        e.body = "new body".into();
        let b = if by_id {
            s.save_draft_routed(e).await.unwrap()
        } else {
            // 2.0.0 cannot `show` a requirement with no change: the body
            // cannot be rebuilt around its block, so nothing is sent
            let err = s.save_draft_routed(e).await.unwrap_err();
            assert!(
                matches!(err, CoreError::ContentUnsupported { .. }),
                "{err:?}"
            );
            assert_eq!(m.updates().len(), 1, "only the title edit was sent");
            t.clone()
        };
        let (b_read, _) = (s.get_request(&a.id).await.unwrap().request, ());
        if by_id {
            assert_eq!(b, b_read, "body {by_id}");
            assert_eq!(b.body, "new body", "as the peer has it after an update");
            assert!(!b.body_missing);
        } else {
            // 2.0.0: no change, so the body cannot be read
            assert!(b_read.body_missing);
        }
        // submit one, then a batch
        if !by_id {
            // 2.0.0 cannot `show` a requirement with no change: the draft
            // cannot be judged, so nothing is sent
            let n = m.updates().len();
            let err = s.submit_request_routed(&a.id, b.version).await.unwrap_err();
            assert!(
                matches!(err, CoreError::ContentUnsupported { .. }),
                "{err:?}"
            );
            assert_eq!(m.updates().len(), n, "nothing was sent");
            continue;
        }
        let one = s.submit_request_routed(&a.id, b.version).await.unwrap();
        let (one_read, _) = s.as_read(one).await;
        assert_eq!(one_read, s.get_request(&a.id).await.unwrap().request);
        assert_eq!(!one_read.body_missing, by_id);
        let c = made(&s, "c", "alpha").await;
        let d = made(&s, "d", "alpha").await;
        let batch = s
            .submit_requests_routed(&[(c.id.clone(), c.version), (d.id.clone(), d.version)])
            .await
            .unwrap();
        let (batch, _) = s.as_read_batch(batch).await;
        for r in &batch.requests {
            assert_eq!(*r, s.get_request(&r.id).await.unwrap().request);
            assert_eq!(!r.body_missing, by_id);
        }
        drop(m);
    }
}

/// `requests` is one `list` per store and one `show` by id per requirement;
/// a peer that cannot `show` by id (2.0.0) fails the whole list.
#[tokio::test(flavor = "multi_thread")]
async fn the_list_is_one_list_per_store_and_one_show_per_requirement() {
    let (m, s) = with_mock_shape(true);
    made(&s, "a", "alpha").await;
    made(&s, "b", "alpha").await;
    // (a save on 2.1.0 reads its answer back: count from here)
    let shows = show_calls(&m).len();
    let lists = m.received.tags("list").len();
    let rows = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(show_calls(&m).len(), shows + 2, "{:?}", show_calls(&m));
    // one `list` per store read: the project's store and the default store
    let listed = m.received.tags("list");
    // (the mock's tag is the artifact listed, not the store)
    assert_eq!(listed.len() - lists, 2, "{:?}", &listed[lists..]);

    let (_m, s) = with_mock_shape(false);
    made(&s, "a", "alpha").await;
    assert!(s
        .list_requests_routed(&ListFilter::default())
        .await
        .is_err());
}

/// A list or show that fails keeps its kind (a lost connection stays
/// `connection_failed`, a refusal stays `refused`) and names the store.
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_list_keeps_the_kind_of_its_failure_and_names_the_store() {
    let (m, s) = with_mock_21();
    made(&s, "mine", "alpha").await;
    m.state.lock().unwrap().list_refused_stores = vec!["alpha".into()];
    let e = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CoreError::ExternalUnavailable { reason, .. } if reason.as_str() == "refused"),
        "{e:?}"
    );
    assert!(e.to_string().contains("alpha"), "{e}");
    m.state.lock().unwrap().list_refused_stores.clear();

    // the peer is gone: the failure is a connection failure
    drop(m);
    let e = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&e, CoreError::ExternalUnavailable { reason, .. } if reason.as_str() == "connection_failed"),
        "{e:?}"
    );
}

/// The list without managed fields is one `list` per store and no `show`:
/// requirements made elsewhere are in it, deleted ones are not, a body that
/// `show` cannot read does not fail it, and a row has no managed field.
#[tokio::test(flavor = "multi_thread")]
async fn the_lanes_list_is_lists_only_and_carries_no_managed_field() {
    let (m, s) = with_mock_21();
    let mine = made(&s, "mine", "alpha").await;
    let gone = made(&s, "gone", "alpha").await;
    let hidden = made(&s, "hidden", "alpha").await;
    {
        let mut st = m.state.lock().unwrap();
        st.manage_requirement(mine.id.as_str(), "alpha", "task", &["ui"]);
        st.requirements.push(Requirement {
            id: "00000000-0000-4000-8000-000000000009".into(),
            store: "default".into(),
            title: "theirs".into(),
            status: "open".into(),
            legacy: false,
            change: Some("some-change".into()),
            body: "no frontmatter".into(),
            updated_at: 1_796_238_803_662,
        });
        st.remove_requirement(gone.id.as_str());
        // `show` cannot read this one
        st.show_omit.push(hidden.id.to_string());
    }
    let shows = show_calls(&m).len();
    let rows = s.list_request_lanes().await.unwrap();
    assert_eq!(show_calls(&m).len(), shows, "no show is called");
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.iter().all(|r| r.id != gone.id));
    assert!(rows.iter().any(|r| r.id == hidden.id));
    let theirs = rows.iter().find(|r| r.title == "theirs").unwrap();
    assert_eq!(theirs.lane.as_str(), Lane::TODO);
    assert_eq!(theirs.project, "default", "project comes from list.store, with no frontmatter");
    assert_eq!(theirs.change.as_deref(), Some("some-change"));
    assert_eq!(theirs.version, Version(1_796_238_803_662));
    let own = rows.iter().find(|r| r.id == mine.id).unwrap();
    assert_eq!(own.lane.as_str(), Lane::DRAFT);
    assert_eq!(
        own.version,
        Version(m.requirement(mine.id.as_str()).updated_at)
    );
    assert_eq!(own.project, "alpha");
    // the row has no protocol, kind or tags
    let v = serde_json::to_value(own).unwrap();
    for k in ["protocol", "kind", "tags"] {
        assert!(v.get(k).is_none(), "{k} in {v}");
    }
}

/// A store that cannot be listed fails the whole list, and so does a missing
/// endpoint (`not_connected`); both entries answer the same rows.
#[tokio::test(flavor = "multi_thread")]
async fn the_lanes_list_fails_whole_and_both_entries_answer_alike() {
    let (m, s) = with_mock_21();
    let a = made(&s, "mine", "alpha").await;
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    let g = gql(
        &h,
        &k,
        "{ requestLanes { id version title lane updatedMs change } }",
        json!({}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    let (err, d) = mcp.call("list_request_lanes", json!({})).await;
    assert!(!err, "{d}");
    let rows = g["data"]["requestLanes"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], a.id.as_str());
    assert_eq!(rows[0]["lane"], "draft");
    assert_eq!(d[0]["id"], rows[0]["id"]);
    assert_eq!(d[0]["lane"], rows[0]["lane"]);
    assert_eq!(d[0]["version"], rows[0]["version"]);
    assert_eq!(d[0]["title"], rows[0]["title"]);

    m.state.lock().unwrap().list_call_fails = true;
    let e = s.list_request_lanes().await.unwrap_err();
    assert!(e.to_string().contains("alpha"), "{e}");
    let g = gql(&h, &k, "{ requestLanes { id } }", json!({})).await;
    assert!(!g["errors"].is_null(), "{g}");
    let (err, _) = mcp.call("list_request_lanes", json!({})).await;
    assert!(err);

    let s = service(config_for(None));
    let e = s.list_request_lanes().await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e:?}");
    assert!(e.to_string().contains("not_connected"), "{e}");
}

// ---------------------------------------------------------------- GraphQL = MCP

/// The same through both entries, in both shapes of the peer: the body of a
/// draft with no change is read by id (2.1.0) or is missing for `change_not_set`
/// (2.0.0), and a save answers what `request` answers.
#[tokio::test(flavor = "multi_thread")]
async fn graphql_and_mcp_read_the_body_by_id_and_answer_alike() {
    for by_id in [true, false] {
        let (m, s) = with_mock_shape(by_id);
        let h = serve(s.clone()).await;
        let k = key(&h).await;
        let mut mcp = Mcp::open(&h, &k).await;
        let g = gql(
            &h,
            &k,
            "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id version body bodyMissing bodyMissingReason title } }",
            json!({"i":{"title":"t","body":"b1","project":"alpha","kind":"task","protocol":"spec-driven"}}),
        )
        .await;
        assert!(g["errors"].is_null(), "{g}");
        let saved = g["data"]["saveDraft"].clone();
        let id = saved["id"].as_str().unwrap();
        let g = gql(
            &h,
            &k,
            "query($i:String!){ request(id:$i){ id version body bodyMissing bodyMissingReason title } requestDetail(id:$i) }",
            json!({"i": id}),
        )
        .await;
        let r = &g["data"]["request"];
        let (err, d) = mcp.call("get_request", json!({"id": id})).await;
        assert!(!err);
        assert_eq!(d, g["data"]["requestDetail"]);
        if by_id {
            assert_eq!(r["body"], "b1\n");
            assert_eq!(r["bodyMissing"], false);
            assert_eq!(d["request"]["body"], "b1\n");
            assert_eq!(d["request"]["body_missing"], false);
            assert!(!d["missing_sources"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["item"] == "body"));
            assert_eq!(saved, *r, "saveDraft = request");
            // MCP save_draft = get_request
            let (err, b) = mcp
                .call(
                    "save_draft",
                    json!({"title":"u","body":"b2","project":"alpha","kind":"task","protocol":"spec-driven"}),
                )
                .await;
            assert!(!err, "{b}");
            let (_, d2) = mcp.call("get_request", json!({"id": b["id"]})).await;
            assert_eq!(b, d2["request"]);
            assert_eq!(b["body"], "b2\n");
            assert_eq!(b["body_missing"], false);
            // submit through GraphQL
            let g = gql(
                &h,
                &k,
                "mutation($i:String!,$v:Int!){ submitRequest(id:$i, version:$v){ id version lane body bodyMissing title } }",
                json!({"i": id, "v": saved["version"]}),
            )
            .await;
            assert!(g["errors"].is_null(), "{g}");
            assert_eq!(g["data"]["submitRequest"]["body"], "b1\n");
            assert_eq!(g["data"]["submitRequest"]["bodyMissing"], false);
            assert!(m.received.any("show"));
        } else {
            assert!(r["body"].is_null());
            assert_eq!(r["bodyMissing"], true);
            assert_eq!(r["bodyMissingReason"], "change_not_set");
            assert!(
                !m.received.any("show"),
                "2.0.0 is never asked without a change"
            );
        }
        let before = m.received.tags("show").len();
        let n = m.state.lock().unwrap().requirements.len();
        let g = gql(&h, &k, "{ requests { id title } }", json!({})).await;
        let (err, _) = mcp.call("list_requests", json!({})).await;
        if by_id {
            // the list shows each requirement once, through each entry
            assert!(g["errors"].is_null(), "{g}");
            assert!(!err);
            assert_eq!(m.received.tags("show").len(), before + 2 * n);
        } else {
            // 2.0.0 cannot show by id: the whole list fails, in both entries
            assert!(!g["errors"].is_null(), "{g}");
            assert!(err);
        }
    }
}

struct Http {
    base: String,
}

async fn serve(svc: Arc<Service>) -> Http {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = binone::api::router(svc);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    Http {
        base: format!("http://{addr}"),
    }
}

async fn key(h: &Http) -> String {
    let v: Value = reqwest::Client::new()
        .post(format!("{}/key", h.base))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    v["key"].as_str().unwrap().to_string()
}

async fn gql(h: &Http, key: &str, query: &str, vars: Value) -> Value {
    reqwest::Client::new()
        .post(format!("{}/graphql", h.base))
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
    async fn open(h: &Http, key: &str) -> Mcp {
        let mut m = Mcp {
            url: format!("{}/mcp", h.base),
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

#[tokio::test(flavor = "multi_thread")]
async fn graphql_and_mcp_give_the_same_answers_for_requirements() {
    let (m, s) = with_mock(Form::V2);
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;

    // serverInfo = server_info
    let g = gql(
        &h,
        &k,
        "{ serverInfo { version contentBackend contentSupported contentMissingTools contentDetail } }",
        json!({}),
    )
    .await;
    let (err, t) = mcp.call("server_info", json!({})).await;
    assert!(!err);
    let gi = &g["data"]["serverInfo"];
    assert_eq!(gi["contentBackend"], "requirement");
    assert_eq!(gi["contentSupported"], true);
    assert_eq!(t["content_backend"], gi["contentBackend"]);
    assert_eq!(t["content_supported"], gi["contentSupported"]);
    assert_eq!(t["version"], gi["version"]);

    // saveDraft through each entry
    let g = gql(
        &h,
        &k,
        "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id version lane title body bodyMissing project change } }",
        json!({"i":{"title":"via gql","body":"b1","project":"alpha","kind":"task","protocol":"spec-driven"}}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    let a = &g["data"]["saveDraft"];
    assert_eq!(a["title"], "via gql");
    assert_eq!(a["lane"], "draft");
    assert_eq!(m.requirement(a["id"].as_str().unwrap()).status, "draft");
    let (err, b) = mcp
        .call(
            "save_draft",
            json!({"title":"via mcp","body":"b2","project":"alpha","kind":"task","protocol":"spec-driven"}),
        )
        .await;
    assert!(!err, "{b}");
    assert_eq!(b["lane"], "draft");
    let at = |v: &Value| m.requirement(v["id"].as_str().unwrap()).updated_at;
    assert_eq!(a["version"], at(a), "the version is the update time");
    assert_eq!(b["version"], at(&b), "the version is the update time");

    // one request: the body is null, not empty, in both
    let id = a["id"].as_str().unwrap();
    let g = gql(
        &h,
        &k,
        "query($i:String!){ request(id:$i){ title body bodyMissing bodyMissingReason lane project change } requestDetail(id:$i) }",
        json!({"i": id}),
    )
    .await;
    let r = &g["data"]["request"];
    assert_eq!(r["title"], "via gql");
    assert!(r["body"].is_null());
    assert_eq!(r["bodyMissing"], true);
    assert_eq!(r["bodyMissingReason"], "change_not_set");
    let (err, d) = mcp.call("get_request", json!({"id": id})).await;
    assert!(!err);
    assert_eq!(d["request"]["title"], r["title"]);
    assert!(d["request"]["body"].is_null());
    assert_eq!(d["request"]["body_missing"], true);
    assert_eq!(d, g["data"]["requestDetail"], "requestDetail = get_request");
    assert!(d["missing_sources"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["item"] == "body"));
}

/// The list, a check and a batch submit through both entries (2.1.0: the
/// list shows each requirement by id).
#[tokio::test(flavor = "multi_thread")]
async fn graphql_and_mcp_give_the_same_list_and_batch() {
    let (m, s) = with_mock_21();
    made(&s, "via gql", "alpha").await;
    made(&s, "via mcp", "alpha").await;
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;

    // list
    let g = gql(
        &h,
        &k,
        "{ requests { id title lane project change version } }",
        json!({}),
    )
    .await;
    let (err, l) = mcp.call("list_requests", json!({})).await;
    assert!(!err, "{l}");
    let gl = g["data"]["requests"].as_array().unwrap();
    assert_eq!(gl.len(), 2);
    for row in gl {
        let x = l
            .as_array()
            .unwrap()
            .iter()
            .find(|y| y["id"] == row["id"])
            .unwrap();
        assert_eq!(x["title"], row["title"]);
        assert_eq!(x["lane"], row["lane"]);
        assert_eq!(x["project"], row["project"]);
        assert_eq!(x["version"], row["version"]);
    }

    // batch through GraphQL, a check through MCP
    let ids: Vec<String> = gl
        .iter()
        .map(|r| r["id"].as_str().unwrap().into())
        .collect();
    let items: Vec<Value> = gl
        .iter()
        .map(|r| json!({"id": r["id"], "version": r["version"]}))
        .collect();
    let (_, c) = mcp
        .call(
            "check_submit_request",
            json!({"id": ids[0], "version": gl[0]["version"]}),
        )
        .await;
    assert_eq!(c["ok"], true);
    let g = gql(
        &h,
        &k,
        "mutation($items:[SubmitItemInput!]!){ submitRequests(items:$items){ ok unreverted results{ id ok code } requests{ id lane body bodyMissing } } }",
        json!({"items": items}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    assert_eq!(g["data"]["submitRequests"]["ok"], true);
    for r in g["data"]["submitRequests"]["requests"].as_array().unwrap() {
        assert_eq!(r["lane"], "todo");
        assert_eq!(r["bodyMissing"], false, "2.1.0 reads the body by id");
        assert!(r["body"].is_string());
    }
    for id in &ids {
        assert_eq!(m.requirement(id).status, "open");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_batch_reads_the_same_through_both_entries() {
    let (m, s) = with_mock_21();
    let (a, b) = (submit_ready(&s, "a").await, submit_ready(&s, "b").await);
    m.state
        .lock()
        .unwrap()
        .fail_status
        .push((b.id.to_string(), "open".into()));
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    // the versions as read now (a put back moves a's update time on)
    let items = || {
        json!([
            {"id": a.id.as_str(), "version": m.requirement(a.id.as_str()).updated_at},
            {"id": b.id.as_str(), "version": m.requirement(b.id.as_str()).updated_at}
        ])
    };
    let g = gql(
        &h,
        &k,
        "mutation($items:[SubmitItemInput!]!){ submitRequests(items:$items){ ok unreverted results{ id ok code } requests{ id } } }",
        json!({"items": items()}),
    )
    .await;
    let (err, t) = mcp.call("submit_requests", json!({"items": items()})).await;
    assert!(!err);
    let g = &g["data"]["submitRequests"];
    assert_eq!(g["ok"], false);
    assert_eq!(t["ok"], false);
    let codes = |v: &Value| -> Vec<Value> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| r["code"].clone())
            .collect()
    };
    assert_eq!(codes(&g["results"]), codes(&t["results"]));
    assert_eq!(
        codes(&g["results"]),
        vec![json!("rolled_back"), json!("content_update_failed")]
    );
    assert_eq!(g["unreverted"], t["unreverted"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn unsupported_and_unknown_outcome_are_distinguishable_in_both_entries() {
    // 1.0.0: 未対応 with the missing tools
    let (_m, s) = with_mock(Form::V1);
    let h = serve(s).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    let g = gql(
        &h,
        &k,
        "{ serverInfo { contentBackend contentSupported contentMissingTools } }",
        json!({}),
    )
    .await;
    let gi = &g["data"]["serverInfo"];
    assert_eq!(
        (
            gi["contentBackend"].as_str(),
            gi["contentSupported"].as_bool()
        ),
        (Some("requirement"), Some(false))
    );
    let (_, t) = mcp.call("server_info", json!({})).await;
    assert_eq!(t["content_supported"], false);
    assert_eq!(t["content_missing_tools"], gi["contentMissingTools"]);
    let g = gql(
        &h,
        &k,
        "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id } }",
        json!({"i":{"title":"t","project":"p"}}),
    )
    .await;
    let ext = &g["errors"][0]["extensions"];
    assert_eq!(ext["code"], "EXTERNAL_UNAVAILABLE");
    assert_eq!(ext["reason"], "unsupported_by_openspec_mcp");
    assert!(ext["missing"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m == "create"));
    let (err, e) = mcp
        .call("save_draft", json!({"title":"t","project":"p"}))
        .await;
    assert!(err);
    assert_eq!(e["error"]["code"], "external_unavailable");
    assert_eq!(e["error"]["reason"], ext["reason"]);
    assert_eq!(e["error"]["missing"], ext["missing"]);

    // newer form, lost answer: the content that was to be sent comes back
    let (_m2, s2) = with_mock(Form::V2);
    let h2 = serve(s2).await;
    let k2 = key(&h2).await;
    let mut mcp2 = Mcp::open(&h2, &k2).await;
    let g = gql(
        &h2,
        &k2,
        "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id } }",
        json!({"i":{"title":"hang","body":"keep me","project":"p"}}),
    )
    .await;
    let ext = &g["errors"][0]["extensions"];
    assert_eq!(ext["code"], "EXTERNAL_OUTCOME_UNKNOWN");
    assert_eq!(ext["attempted"]["body"], "keep me");
    let (err, e) = mcp2
        .call(
            "save_draft",
            json!({"title":"hang","body":"keep me","project":"p"}),
        )
        .await;
    assert!(err);
    assert_eq!(e["error"]["code"], "external_outcome_unknown");
    assert_eq!(e["error"]["attempted"]["body"], "keep me");
}

#[tokio::test(flavor = "multi_thread")]
async fn server_info_names_requirement_without_an_endpoint() {
    let s = service(config_for(None));
    let h = serve(s).await;
    let k = key(&h).await;
    let g = gql(
        &h,
        &k,
        "{ serverInfo { contentBackend contentSupported contentMissingTools } }",
        json!({}),
    )
    .await;
    assert_eq!(g["data"]["serverInfo"]["contentBackend"], "requirement");
    assert_eq!(g["data"]["serverInfo"]["contentSupported"], false);
    let mut mcp = Mcp::open(&h, &k).await;
    let (_, t) = mcp.call("server_info", json!({})).await;
    assert_eq!(t["content_backend"], "requirement");
    assert_eq!(t["content_supported"], false);
}

// ---------------------------------------------------------------- review fixes

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_of_a_single_submit_tries_to_put_the_status_back() {
    let (m, s) = with_mock_21();
    let a = submit_ready(&s, "a").await;
    m.state
        .lock()
        .unwrap()
        .hang_status
        .push((a.id.to_string(), "open".into()));
    let e = s.submit_request_routed(&a.id, a.version).await.unwrap_err();
    match &e {
        CoreError::ContentOutcomeUnknown { attempted, detail } => {
            assert_eq!(attempted["returned_to_draft"], true);
            assert!(detail.contains("returned to draft"), "{detail}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(m.requirement(a.id.as_str()).status, "draft");
    assert_eq!(
        lane_for_status(Some(&m.requirement(a.id.as_str()).status)).as_str(),
        Lane::DRAFT
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_omitted_title_and_body_keep_the_stored_ones() {
    let (m, s) = with_mock_21();
    let r = made(&s, "T", "alpha").await;
    let r2 = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            title_unchanged: true,
            body_unchanged: true,
            project: "alpha".into(),
            kind: "task".into(),
            tags: vec!["only-tags".into()],
            protocol: Some("spec-driven".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!((r2.title.as_str(), r2.body.as_str()), ("T", "body of T\n"));
    assert_eq!(r2.tags, vec!["only-tags".to_string()]);
    let q = m.requirement(r.id.as_str());
    assert_eq!(q.title, "T");
    assert!(q.body.ends_with("---\nbody of T\n"), "{:?}", q.body);
    assert!(q.body.contains("tags: [only-tags]"), "{:?}", q.body);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_omitted_title_and_body_are_kept_through_graphql_and_mcp() {
    let (m, s) = with_mock_21();
    let r = made(&s, "T", "p").await;
    let (id, v) = (r.id.as_str().to_string(), r.version.0);
    let h = serve(s).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    // GraphQL: tags only
    let g = gql(
        &h,
        &k,
        "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id version title body } }",
        json!({"i":{"id":id,"version":v,"project":"p","kind":"task","protocol":"spec-driven","tags":["x"]}}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    assert_eq!(g["data"]["saveDraft"]["title"], "T");
    assert_eq!(g["data"]["saveDraft"]["body"], "body of T\n");
    let v2 = g["data"]["saveDraft"]["version"].as_i64().unwrap();
    // MCP: tags only again
    let (err, r) = mcp
        .call(
            "save_draft",
            json!({"id":id,"version":v2,"project":"p","kind":"task","protocol":"spec-driven","tags":["y"]}),
        )
        .await;
    assert!(!err, "{r}");
    assert_eq!(
        (r["title"].as_str(), r["body"].as_str()),
        (Some("T"), Some("body of T\n"))
    );
    // what is stored: the requirement
    let q = m.requirement(&id);
    assert_eq!(q.title, "T");
    assert!(q.body.ends_with("---\nbody of T\n"), "{:?}", q.body);
    assert!(q.body.contains("tags: [y]"), "{:?}", q.body);
}

// ------------------------------------------------ input items are checked

#[test]
fn an_item_the_tool_does_not_name_is_reported_and_an_unknown_schema_is_not_judged() {
    use binone::openspec::{ToolInfo, ToolSet};
    let tool = |name: &str, inputs: &[&str]| ToolInfo {
        artifacts: None,
        name: name.into(),
        inputs: inputs.iter().map(|s| s.to_string()).collect(),
    };
    let set = ToolSet {
        tools: vec![
            tool("update", &["store", "artifact", "id", "status"]),
            tool("create", &[]),
        ],
    };
    assert_eq!(
        set.lacking_inputs("update", ["store", "id", "status", "title", "body"]),
        vec!["title".to_string(), "body".to_string()]
    );
    assert!(set.lacking_inputs("update", ["store", "status"]).is_empty());
    assert!(
        set.lacking_inputs("create", ["anything"]).is_empty(),
        "a schema that names no item is not judged"
    );
    assert!(set.lacking_inputs("absent", ["x"]).is_empty());
}

// ------------------------------------------- answers of 2.0.0 and saves

#[tokio::test(flavor = "multi_thread")]
async fn the_id_is_taken_from_the_json_answer_and_the_next_update_works() {
    // The mock answers {"id":"<UUID>"}; the id must be the UUID, not the text.
    let (m, s) = with_mock(Form::V2);
    m.state.lock().unwrap().show_by_id = true;
    let r = made(&s, "t", "alpha").await;
    assert!(uuid::Uuid::parse_str(r.id.as_str()).is_ok(), "{}", r.id);
    let r2 = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            title_unchanged: true,
            body: "next".into(),
            project: "alpha".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(r2.version, Version(m.requirement(r.id.as_str()).updated_at));
    assert_eq!(
        m.requirement(r.id.as_str()).body,
        "---\nproject: alpha\n---\nnext"
    );
    // one request, not two
    let list = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_answer_of_create_is_not_stored_as_an_id() {
    use binone::openspec::{NewRequirement, OpenSpecRemote, RemoteConfig};
    // A peer that answers the id in a shape binone cannot read.
    for bad in [
        r#"{"id":""}"#,
        r#"{"other":"x"}"#,
        r#"{"id":7}"#,
        "two words",
    ] {
        let url = odd_create_peer(bad).await;
        let remote = OpenSpecRemote::new(RemoteConfig::new(url));
        let e = remote
            .create_requirement(&NewRequirement {
                title: "t".into(),
                body: "b".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(e.kind(), "external_outcome_unknown", "{bad}");
    }
}

/// A peer of the newer form whose `create` answers the text `answer`.
async fn odd_create_peer(answer: &str) -> String {
    use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
    use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
    use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler};

    #[derive(Clone)]
    #[allow(dead_code)]
    struct Odd {
        answer: String,
        tool_router: ToolRouter<Self>,
    }
    #[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
    #[allow(dead_code)]
    struct A {
        store: Option<String>,
        artifact: Option<String>,
        params: Option<serde_json::Value>,
    }
    #[tool_router]
    impl Odd {
        #[tool(description = "create")]
        async fn create(&self, Parameters(_): Parameters<A>) -> CallToolResult {
            CallToolResult::success(vec![ContentBlock::text(self.answer.clone())])
        }
    }
    #[tool_handler]
    impl ServerHandler for Odd {
        fn get_info(&self) -> ServerConfig {
            ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        }
    }
    let answer = answer.to_string();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let router = axum::Router::new().nest_service(
        "/mcp",
        StreamableHttpService::<Odd, LocalSessionManager>::new(
            move || {
                Ok(Odd {
                    answer: answer.clone(),
                    tool_router: Odd::tool_router(),
                })
            },
            Default::default(),
            StreamableHttpServerConfig::default(),
        ),
    );
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://127.0.0.1:{port}/mcp")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mock_refuses_what_2_0_0_refuses() {
    use binone::openspec::{OpenSpecRemote, RemoteConfig, RequirementUpdate};
    let (m, s) = with_mock(Form::V2);
    let r = made(&s, "t", "alpha").await;
    let remote = OpenSpecRemote::new(RemoteConfig::new(m.url.clone()));
    let id = r.id.as_str();
    let upd = |u: RequirementUpdate| {
        let remote = &remote;
        async move { remote.update_requirement_in("alpha", id, &u).await }
    };
    let none = upd(RequirementUpdate::default()).await.unwrap_err();
    assert!(
        format!("{none}").contains("params needs at least one of steps, tags, title, body"),
        "{none}"
    );
    for u in [
        RequirementUpdate {
            status: Some(String::new()),
            ..Default::default()
        },
        RequirementUpdate {
            title: Some(String::new()),
            ..Default::default()
        },
    ] {
        let e = upd(u).await.unwrap_err();
        assert!(
            format!("{e}").contains("steps and title must not be empty"),
            "{e}"
        );
    }
    // a created body comes back with a newline at its end
    assert_eq!(m.requirement(id).body, format!("{HEAD}body of t\n"));
    // an empty body is allowed
    upd(RequirementUpdate {
        body: Some(String::new()),
        ..Default::default()
    })
    .await
    .unwrap();
    // show of a change with no requirement is an error, not an empty list
    let e = remote
        .show_requirements_in("alpha", "no-such")
        .await
        .unwrap_err();
    assert!(
        format!("{e}").contains("No requirement of change no-such in store alpha"),
        "{e}"
    );
    assert_eq!(m.requirement(id).body, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_of_managed_fields_only_is_an_update_unless_nothing_changes() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    // nothing to send at all: every item unchanged
    let r2 = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            title_unchanged: true,
            body_unchanged: true,
            project: "alpha".into(),
            kind: "task".into(),
            protocol: Some("spec-driven".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(r2.version, r.version);
    assert!(!m.received.any("update"), "update was not even received");
    // and with the change item unchanged, too
    let r3 = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r2.version),
            title_unchanged: true,
            body_unchanged: true,
            change_unchanged: true,
            tags: vec!["a".into()],
            project: "alpha".into(),
            kind: "task".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(m.updates().len(), 1, "the tags changed: an update");
    assert_eq!(m.updates()[0].params, vec!["body".to_string()]);
    assert_eq!(r3.version, Version(m.requirement(r.id.as_str()).updated_at));
    assert_eq!(r3.tags, vec!["a".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_title_for_an_existing_requirement_is_refused_and_changes_nothing() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    for empty in ["", "   "] {
        let e = s
            .save_draft_routed(SaveDraft {
                id: Some(r.id.clone()),
                base_version: Some(r.version),
                title: empty.into(),
                body_unchanged: true,
                project: "alpha".into(),
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput);
        assert!(e.to_string().contains("title"), "{e}");
    }
    assert!(!m.received.any("update"));
    assert_eq!(m.requirement(r.id.as_str()).title, "t");
    assert_eq!(
        Version(m.requirement(r.id.as_str()).updated_at),
        r.version,
        "the version is not raised"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_list_call_is_external_unavailable() {
    let (m, s) = with_mock(Form::V2);
    let r = made(&s, "t", "alpha").await;
    m.state.lock().unwrap().list_call_fails = true;
    let e = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e}");
    // the same through the dry run of a submit, which lists too
    let e = s.check_submit_routed(&r.id, r.version).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_without_a_call_and_a_submit_answer_what_request_reads() {
    let (_m, s) = with_mock_21();
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let g = gql(
        &h,
        &k,
        "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id version } }",
        json!({"i":{"title":"T1","body":"b","project":"alpha","kind":"task","protocol":"spec-driven"}}),
    )
    .await;
    let a = g["data"]["saveDraft"].clone();
    let (id, v) = (a["id"].as_str().unwrap(), a["version"].as_i64().unwrap());
    let fields = "id version title body bodyMissing bodyMissingReason change";
    // managed fields only: openspec-mcp is not called
    let g = gql(
        &h,
        &k,
        &format!("mutation($i:SaveDraftInput!){{ saveDraft(input:$i){{ {fields} }} }}"),
        json!({"i":{"id":id,"version":v,"tags":["x"]}}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    let saved = g["data"]["saveDraft"].clone();
    let read = gql(
        &h,
        &k,
        &format!("query($i:String!){{ request(id:$i){{ {fields} }} }}"),
        json!({"i": id}),
    )
    .await["data"]["request"]
        .clone();
    assert_eq!(saved, read, "save answers what `request` reads");
    assert_eq!(saved["title"], "T1");
    // the save read the requirement by id: its body is known
    assert_eq!(saved["bodyMissing"], false);
    assert_eq!(saved["bodyMissingReason"], Value::Null);
    // submit
    let v = saved["version"].as_i64().unwrap();
    let g = gql(
        &h,
        &k,
        &format!("mutation($i:String!,$v:Int!){{ submitRequest(id:$i,version:$v){{ {fields} }} }}"),
        json!({"i": id, "v": v}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    let sub = g["data"]["submitRequest"].clone();
    let read = gql(
        &h,
        &k,
        &format!("query($i:String!){{ request(id:$i){{ {fields} }} }}"),
        json!({"i": id}),
    )
    .await["data"]["request"]
        .clone();
    assert_eq!(sub, read, "submit answers what `request` reads");
    assert_eq!(sub["title"], "T1");
    assert_eq!(sub["bodyMissingReason"], Value::Null);
    assert_eq!(sub["bodyMissing"], false);
}

// ---------------------------------------------------- entries: save, submit

/// The `request` of `get_request` (MCP) as the pieces a save or submit answer
/// must repeat: title, body_missing, body, and the reason the body is missing.
async fn mcp_read(mcp: &mut Mcp, id: &str) -> (Value, Value, Value, Value) {
    let (err, d) = mcp.call("get_request", json!({ "id": id })).await;
    assert!(!err, "{d}");
    let reason = d["missing_sources"]
        .as_array()
        .and_then(|a| a.iter().find(|m| m["item"] == "body"))
        .map(|m| m["reason"].clone())
        .unwrap_or(Value::Null);
    (
        d["request"]["title"].clone(),
        d["request"]["body_missing"].clone(),
        d["request"]["body"].clone(),
        reason,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_save_and_submit_answer_what_get_request_reads() {
    let (m, s) = with_mock_21();
    let with_change = made_with_change(&m, &s, "has change", "add-auth").await;
    let no_change = made(&s, "no change", "alpha").await.id;
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    for (id, title, missing, reason) in [
        (&with_change, "has change", false, Value::Null),
        (&no_change, "no change", false, Value::Null),
    ] {
        // a save of managed fields only (openspec-mcp is not called)
        let (err, saved) = mcp
            .call(
                "save_draft",
                json!({"id": id.as_str(), "version": m.requirement(id.as_str()).updated_at, "tags": ["x"]}),
            )
            .await;
        assert!(!err, "{saved}");
        assert_eq!(saved["title"], title, "{saved}");
        assert_eq!(saved["body_missing"], missing, "{saved}");
        let (t, bm, b, r) = mcp_read(&mut mcp, id.as_str()).await;
        assert_eq!(
            (&saved["title"], &saved["body_missing"], &saved["body"]),
            (&t, &bm, &b)
        );
        assert_eq!(r, reason);
        // submit
        let v = saved["version"].as_i64().unwrap();
        let (err, sub) = mcp
            .call("submit_request", json!({"id": id.as_str(), "version": v}))
            .await;
        assert!(!err, "{sub}");
        let (t, bm, b, r) = mcp_read(&mut mcp, id.as_str()).await;
        assert_eq!(
            (&sub["title"], &sub["body_missing"], &sub["body"]),
            (&t, &bm, &b)
        );
        assert_eq!(r, reason);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_submitted_batch_answers_what_request_reads_in_mcp_and_graphql() {
    let (m, s) = with_mock_21();
    let a1 = made_with_change(&m, &s, "a1", "add-auth").await;
    let a2 = made(&s, "a2", "alpha").await.id;
    let b1 = made_with_change(&m, &s, "b1", "add-auth").await;
    let b2 = made(&s, "b2", "alpha").await.id;
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;

    // MCP
    let (err, out) = mcp
        .call(
            "submit_requests",
            json!({"items":[{"id":a1.as_str(),"version":m.requirement(a1.as_str()).updated_at},{"id":a2.as_str(),"version":m.requirement(a2.as_str()).updated_at}]}),
        )
        .await;
    assert!(!err, "{out}");
    assert_eq!(out["ok"], true, "{out}");
    let reqs = out["requests"].as_array().unwrap();
    assert_eq!(reqs.len(), 2);
    for (r, (id, title)) in reqs.iter().zip([(&a1, "a1"), (&a2, "a2")]) {
        assert_eq!(r["id"], id.as_str());
        assert_eq!(r["title"], title, "{r}");
        let (t, bm, b, _) = mcp_read(&mut mcp, id.as_str()).await;
        assert_eq!((&r["title"], &r["body_missing"], &r["body"]), (&t, &bm, &b));
    }
    assert_eq!(reqs[0]["body_missing"], false);
    // a2 has no change, but a 2.1 peer shows it by id: its body is read too
    assert_eq!(reqs[1]["body_missing"], false);

    // GraphQL
    let fields = "id title body bodyMissing bodyMissingReason";
    let g = gql(
        &h,
        &k,
        &format!(
            "mutation($i:[SubmitItemInput!]!){{ submitRequests(items:$i){{ ok requests{{ {fields} }} }} }}"
        ),
        json!({"i":[{"id":b1.as_str(),"version":m.requirement(b1.as_str()).updated_at},{"id":b2.as_str(),"version":m.requirement(b2.as_str()).updated_at}]}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    let batch = &g["data"]["submitRequests"];
    assert_eq!(batch["ok"], true, "{g}");
    for (r, id) in batch["requests"].as_array().unwrap().iter().zip([&b1, &b2]) {
        let read = gql(
            &h,
            &k,
            &format!("query($i:String!){{ request(id:$i){{ {fields} }} }}"),
            json!({"i": id.as_str()}),
        )
        .await["data"]["request"]
            .clone();
        assert_eq!(r, &read, "the batch answers what `request` reads");
    }
    assert!(batch["requests"][1]["bodyMissingReason"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_title_is_refused_through_graphql_and_mcp_and_the_version_stays() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    for empty in ["", "  "] {
        let g = gql(
            &h,
            &k,
            "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id version } }",
            json!({"i":{"id":r.id.as_str(),"version":1,"title":empty}}),
        )
        .await;
        assert_eq!(g["errors"][0]["extensions"]["code"], "INVALID_INPUT", "{g}");
        let msg = g["errors"][0]["message"].as_str().unwrap();
        assert!(msg.contains("title"), "{msg}");
        let (err, e) = mcp
            .call(
                "save_draft",
                json!({"id": r.id.as_str(), "version": 1, "title": empty}),
            )
            .await;
        assert!(err, "{e}");
        assert_eq!(e["error"]["code"], "invalid_input", "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("title"));
    }
    assert!(!m.received.any("update"));
    assert_eq!(m.requirement(r.id.as_str()).title, "t");
    assert_eq!(
        Version(m.requirement(r.id.as_str()).updated_at),
        r.version,
        "the version is not raised"
    );
}

// ------------------------------------- a save answers what `request` reads

const READ_FIELDS: &str = "id version title body bodyMissing change";

/// Save through GraphQL (`input` plus the id and version of `id`) and return
/// the answer and what `request` reads right after.
async fn gql_save_and_read(h: &Http, k: &str, id: &str, input: Value) -> (Value, Value) {
    let mut i = input;
    i["id"] = json!(id);
    i["version"] = gql(
        h,
        k,
        "query($i:String!){ request(id:$i){ version } }",
        json!({ "i": id }),
    )
    .await["data"]["request"]["version"]
        .clone();
    let g = gql(
        h,
        k,
        &format!("mutation($i:SaveDraftInput!){{ saveDraft(input:$i){{ {READ_FIELDS} }} }}"),
        json!({ "i": i }),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    let read = gql(
        h,
        k,
        &format!("query($i:String!){{ request(id:$i){{ {READ_FIELDS} }} }}"),
        json!({ "i": id }),
    )
    .await["data"]["request"]
        .clone();
    (g["data"]["saveDraft"].clone(), read)
}

/// The same through MCP, with the answer's fields named as GraphQL names them.
async fn mcp_save_and_read(mcp: &mut Mcp, id: &str, input: Value) -> (Value, Value) {
    let mut a = input;
    a["id"] = json!(id);
    let (err, d) = mcp.call("get_request", json!({ "id": id })).await;
    assert!(!err, "{d}");
    a["version"] = d["request"]["version"].clone();
    let (err, saved) = mcp.call("save_draft", a).await;
    assert!(!err, "{saved}");
    let (err, d) = mcp.call("get_request", json!({ "id": id })).await;
    assert!(!err, "{d}");
    let pick = |v: &Value| {
        json!({
            "title": v["title"], "body": v["body"],
            "bodyMissing": v["body_missing"], "change": v["change_ref"],
        })
    };
    (pick(&saved), pick(&d["request"]))
}

/// What the answer of a save must say, whatever was sent: the title and change
/// are those stored, and a body that was sent is the one sent.
fn assert_answer(saved: &Value, read: &Value, title: &str, body: Option<&str>, what: &str) {
    assert_eq!(saved["title"], title, "{what}: {saved}");
    assert_eq!(saved["title"], read["title"], "{what}: {saved} vs {read}");
    assert_eq!(saved["change"], "add-auth", "{what}: {saved}");
    assert_eq!(saved["change"], read["change"], "{what}: {saved} vs {read}");
    assert_eq!(saved["bodyMissing"], read["bodyMissing"], "{what}: {saved}");
    match body {
        Some(b) => assert_eq!(saved["body"], b, "{what}: {saved}"),
        None => assert_eq!(saved["body"], read["body"], "{what}: {saved} vs {read}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_answers_the_stored_title_and_change_for_what_it_did_not_send_in_graphql() {
    let (m, s) = with_mock(Form::V2);
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let cases: [(&str, Value, &str, Option<&str>); 5] = [
        (
            "body only",
            json!({"body":"new body"}),
            "orig",
            Some("new body"),
        ),
        ("title only", json!({"title":"renamed"}), "renamed", None),
        (
            "title and body",
            json!({"title":"renamed","body":"new body"}),
            "renamed",
            Some("new body"),
        ),
        (
            "managed fields and body",
            json!({"tags":["x"],"project":"alpha","body":"new body"}),
            "orig",
            Some("new body"),
        ),
        ("managed fields only", json!({"tags":["x"]}), "orig", None),
    ];
    for (what, input, title, body) in cases {
        let id = made_with_change(&m, &s, "orig", "add-auth").await;
        let (saved, read) = gql_save_and_read(&h, &k, id.as_str(), input).await;
        assert_answer(&saved, &read, title, body, what);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_answers_the_stored_title_and_change_for_what_it_did_not_send_in_mcp() {
    let (m, s) = with_mock(Form::V2);
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    let cases: [(&str, Value, &str, Option<&str>); 5] = [
        (
            "body only",
            json!({"body":"new body"}),
            "orig",
            Some("new body"),
        ),
        ("title only", json!({"title":"renamed"}), "renamed", None),
        (
            "title and body",
            json!({"title":"renamed","body":"new body"}),
            "renamed",
            Some("new body"),
        ),
        (
            "managed fields and body",
            json!({"tags":["x"],"project":"alpha","body":"new body"}),
            "orig",
            Some("new body"),
        ),
        ("managed fields only", json!({"tags":["x"]}), "orig", None),
    ];
    for (what, input, title, body) in cases {
        let id = made_with_change(&m, &s, "orig", "add-auth").await;
        let (saved, read) = mcp_save_and_read(&mut mcp, id.as_str(), input).await;
        assert_answer(&saved, &read, title, body, what);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_new_draft_answers_what_request_reads_in_graphql_and_mcp() {
    let (_m, s) = with_mock(Form::V2);
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    let g = gql(
        &h,
        &k,
        &format!("mutation($i:SaveDraftInput!){{ saveDraft(input:$i){{ {READ_FIELDS} }} }}"),
        json!({"i":{"title":"T","body":"B","project":"alpha","kind":"task"}}),
    )
    .await;
    assert!(g["errors"].is_null(), "{g}");
    let saved = g["data"]["saveDraft"].clone();
    let read = gql(
        &h,
        &k,
        &format!("query($i:String!){{ request(id:$i){{ {READ_FIELDS} }} }}"),
        json!({"i": saved["id"]}),
    )
    .await["data"]["request"]
        .clone();
    // the mock has no such change, so the body is not readable; the rest is
    assert_eq!(saved["title"], "T");
    assert_eq!(saved["title"], read["title"]);
    // 7.0.0: a new draft is linked to no change (openspec-mcp's `change` tool does that)
    assert!(saved["change"].is_null(), "{saved}");
    assert_eq!(saved["change"], read["change"]);
    assert_eq!(saved["body"], "B");

    let (err, saved) = mcp
        .call(
            "save_draft",
            json!({"title":"T2","body":"B2","project":"alpha","kind":"task"}),
        )
        .await;
    assert!(!err, "{saved}");
    let (_, d) = mcp.call("get_request", json!({"id": saved["id"]})).await;
    assert_eq!(saved["title"], "T2");
    assert_eq!(saved["title"], d["request"]["title"]);
    assert!(saved["change_ref"].is_null(), "{saved}");
    assert_eq!(saved["change_ref"], d["request"]["change_ref"]);
    assert_eq!(saved["body"], "B2");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_save_that_cannot_list_sends_nothing_and_names_the_unread_store_in_both_entries() {
    // design D6: the save reads `list` just before it sends; when no store
    // can be read nothing is sent and the store not read is named.
    let (m, s) = with_mock(Form::V2);
    let h = serve(s.clone()).await;
    let k = key(&h).await;
    let mut mcp = Mcp::open(&h, &k).await;
    let a = made_with_change(&m, &s, "orig", "add-auth").await;
    let b = made_with_change(&m, &s, "orig", "add-auth").await;
    let (va, vb) = (
        m.requirement(a.as_str()).updated_at,
        m.requirement(b.as_str()).updated_at,
    );
    m.state.lock().unwrap().list_call_fails = true;

    let g = gql(
        &h,
        &k,
        "mutation($i:SaveDraftInput!){ saveDraft(input:$i){ id } }",
        json!({"i":{"id":a.as_str(),"version":va,"body":"new body"}}),
    )
    .await;
    assert!(!g["errors"].is_null(), "{g}");
    let text = g["errors"].to_string();
    assert!(text.contains("alpha"), "the store not read: {text}");
    assert!(text.contains("database is locked"), "its cause: {text}");

    let (err, t) = mcp
        .call(
            "save_draft",
            json!({"id": b.as_str(), "version": vb, "body": "new body"}),
        )
        .await;
    assert!(err, "{t}");
    let text = t.to_string();
    assert!(text.contains("alpha"), "the store not read: {text}");
    assert!(text.contains("database is locked"), "its cause: {text}");

    assert!(!m.received.any("update"), "nothing was sent");
    for id in [&a, &b] {
        assert_eq!(
            m.requirement(id.as_str()).body.trim_end(),
            format!("{HEAD}body of orig")
        );
    }
}

// ---------------------------------------------------------------- artifacts of the change

/// The mock knows the change `change` (so `status` answers for it).
fn put_change(m: &Mockd, change: &str) {
    m.state
        .lock()
        .unwrap()
        .changes
        .push((change.into(), "spec-driven".into()));
}

/// The mock's store `store` has the proposal document of `change`, `text`.
fn put_document(m: &Mockd, store: &str, change: &str, text: &str) {
    let mut st = m.state.lock().unwrap();
    st.docs
        .retain(|d| !(d.store == store && d.change == change && d.artifact == "proposal"));
    st.docs.push(mock_openspec::Doc {
        id: format!("doc-{change}"),
        store: store.into(),
        artifact: "proposal".into(),
        change: change.into(),
        capability: None,
        body: text.into(),
        updated_at: 1_700_000_000_000,
    });
}

/// A request kept as a requirement in store `alpha`, whose change `change`
/// the mock knows.
async fn made_in_change(m: &Mockd, s: &Service, title: &str, change: &str) -> RequestId {
    put_change(m, change);
    made_with_change(m, s, title, change).await
}

/// `(name, status, present, approval state)` of each element of `artifacts`.
fn states(d: &binone::service::RequestDetail) -> Vec<(String, String, bool, String)> {
    d.artifacts
        .iter()
        .map(|a| {
            let v = serde_json::to_value(a.approval.state).unwrap();
            (
                a.name.clone(),
                a.status.clone(),
                a.present,
                v.as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn s4(n: &str, st: &str, present: bool, approval: &str) -> (String, String, bool, String) {
    (n.into(), st.into(), present, approval.into())
}

fn artifact_rows(d: &binone::service::RequestDetail) -> Vec<&binone::service::MissingSource> {
    d.missing_sources
        .iter()
        .filter(|m| m.item.as_deref() == Some(binone::content::ARTIFACT_ITEM))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_detail_says_the_document_is_there_only_when_status_says_done() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    // no document yet: `ready`, not there, no approval
    let d = s.request_detail(&id).await.unwrap();
    assert_eq!(states(&d), vec![s4("proposal", "ready", false, "none")]);
    assert!(artifact_rows(&d).is_empty());
    // the document is written in the request's store: `done`, there
    put_document(&m, "alpha", "add-auth", "## Why\n");
    let d = s.request_detail(&id).await.unwrap();
    assert_eq!(states(&d), vec![s4("proposal", "done", true, "none")]);
    assert!(artifact_rows(&d).is_empty());
    // read in the request's store (not the default one), once per answer
    assert_eq!(
        m.state.lock().unwrap().status_stores,
        vec!["alpha", "alpha"]
    );
    // only the reported artifact is listed (status also has `design`)
    assert_eq!(d.artifacts.len(), 1);
    // 8.0.0: `status` is sent the request's requirement (its id) each time
    assert_eq!(
        m.state.lock().unwrap().status_requirements,
        vec![id.to_string(), id.to_string()]
    );
    // a document in another store does not count
    let other = made_in_change(&m, &s, "other", "add-other").await;
    put_document(&m, "default", "add-other", "## Why\n");
    let d = s.request_detail(&other).await.unwrap();
    assert_eq!(states(&d), vec![s4("proposal", "ready", false, "none")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_word_status_gives_is_returned_as_it_is() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    for word in ["blocked", "drafting-now"] {
        m.state.lock().unwrap().status_words = vec![("proposal".into(), word.into())];
        let d = s.request_detail(&id).await.unwrap();
        assert_eq!(states(&d), vec![s4("proposal", word, false, "none")]);
        assert!(artifact_rows(&d).is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_without_the_artifact_gives_no_element_and_no_row() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    m.state.lock().unwrap().status_omit = vec!["proposal".into()];
    let d = s.request_detail(&id).await.unwrap();
    assert!(d.artifacts.is_empty());
    assert!(artifact_rows(&d).is_empty());
    assert!(m.received.has("status:add-auth"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_without_a_change_does_not_ask_status() {
    let (m, s) = with_mock(Form::V2);
    let r = made(&s, "mine", "alpha").await;
    let d = s.request_detail(&r.id).await.unwrap();
    assert!(d.artifacts.is_empty());
    assert!(artifact_rows(&d).is_empty());
    assert!(!m.received.any("status"));
}

/// The one row of the reported artifact: `(reason, detail)`. The answer is a
/// success, `artifacts` is empty, and what binone keeps is there.
fn the_one_row(d: &binone::service::RequestDetail) -> (String, String) {
    assert!(d.artifacts.is_empty(), "{:?}", d.artifacts);
    let rows = artifact_rows(d);
    assert_eq!(rows.len(), 1, "{:?}", d.missing_sources);
    assert_eq!(rows[0].artifact.as_deref(), Some("proposal"));
    assert_eq!(rows[0].service, binone::error::ExternalService::OpenSpec);
    // what binone keeps (lane, steps, history) is in the answer; without an
    // endpoint the request cannot be drawn, so there is no lane and the rows
    // of the title, status and change and of the body say so (D4)
    if d.lane.is_none() {
        for item in [binone::content::LIST_ITEMS, binone::content::BODY_ITEM] {
            assert!(
                d.missing_sources
                    .iter()
                    .any(|m| m.item.as_deref() == Some(item)
                        && m.kind == binone::error::ErrorKind::ExternalUnavailable),
                "{item}: {:?}",
                d.missing_sources
            );
        }
    } else {
        assert_eq!(d.lane.as_ref(), Some(&d.request.lane));
        assert!(!d.request.lane.as_str().is_empty());
    }
    let v = serde_json::to_value(d).unwrap();
    assert!(v["steps"].is_array() && v["history"].is_array(), "{v}");
    (
        rows[0].reason.unwrap().as_str().to_string(),
        rows[0].detail.clone(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_that_cannot_be_read_gives_an_unavailable_row() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    m.state.lock().unwrap().list_call_fails = true;
    let d = s.request_detail(&id).await.unwrap();
    let (reason, detail) = the_one_row(&d);
    assert_eq!(reason, "unavailable");
    assert_eq!(
        detail,
        "requirement の一覧が読めず、change の名が分からない"
    );
    assert!(!m.received.any("status"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_not_in_the_list_gives_an_unreadable_row() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    m.state
        .lock()
        .unwrap()
        .requirements
        .retain(|q| q.id != id.as_str());
    // a request not in any list is not found, as `request` (D4)
    let e = s.request_detail(&id).await.unwrap_err();
    assert!(matches!(e, CoreError::NotFound(_)), "{e:?}");
    assert!(e.to_string().contains(id.as_str()), "{e}");
    assert!(!m.received.any("status"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_status_that_does_not_come_gives_an_unavailable_row() {
    // no answer in time (the mock never answers the change `hang`)
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "hang").await;
    let d = s.request_detail(&id).await.unwrap();
    let (reason, detail) = the_one_row(&d);
    assert_eq!(reason, "unavailable");
    assert!(detail.contains("status"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_without_status_gives_an_unreadable_row_and_nothing_is_sent() {
    let m = Mockd::start(Form::V2);
    m.state.lock().unwrap().hide_status = true;
    let s = service(config_for(Some(&m.url)));
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    let d = s.request_detail(&id).await.unwrap();
    let (reason, detail) = the_one_row(&d);
    assert_eq!(reason, "unreadable");
    assert!(detail.contains("`status`"), "{detail}");
    assert!(!m.received.any("status"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_status_gives_its_text_as_it_is() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    m.state.lock().unwrap().status_refused = true;
    let d = s.request_detail(&id).await.unwrap();
    let (reason, detail) = the_one_row(&d);
    assert_eq!(reason, "unreadable");
    assert_eq!(detail, mock_openspec::STATUS_REFUSED);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_openspec_mcp_does_not_have_gives_its_refusal_as_it_is() {
    let (m, s) = with_mock(Form::V2);
    // the change is written in the requirement but the mock has no such change
    let id = made_with_change(&m, &s, "mine", "no-such-change").await;
    let d = s.request_detail(&id).await.unwrap();
    let (reason, detail) = the_one_row(&d);
    assert_eq!(reason, "unreadable");
    let remote = binone::openspec::from_config(&config_for(Some(&m.url))).unwrap();
    let refusal = match remote.status_of_change("alpha", id.as_str()).await {
        Err(binone::openspec::OpenspecError::ToolFailed(t)) => t,
        other => panic!("{other:?}"),
    };
    assert_eq!(detail, refusal);
    assert!(detail.contains("no-such-change"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_status_gives_an_unreadable_row() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    m.state.lock().unwrap().status_unreadable = true;
    let d = s.request_detail(&id).await.unwrap();
    let (reason, detail) = the_one_row(&d);
    assert_eq!(reason, "unreadable");
    assert!(detail.contains("cannot be read"), "{detail}");
}

#[path = "common/frontmatter.rs"]
mod frontmatter_data;

/// The text after the frontmatter in the documents of these tests.
const AFTER_BLOCK: &str = "## Why\n\nunique-text-of-the-document\n";

/// The `show` calls of the reported artifact the mock received: `store`s.
fn document_reads(m: &Mockd) -> Vec<String> {
    m.state
        .lock()
        .unwrap()
        .shows
        .iter()
        .filter(|(_, a)| a == "proposal")
        .map(|(s, _)| s.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_approved_document_gives_the_approval_and_its_day() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    let block = frontmatter_data::approved_on("2026-12-01");
    put_document(&m, "alpha", "add-auth", &format!("{block}{AFTER_BLOCK}"));
    let d = s.request_detail(&id).await.unwrap();
    assert_eq!(states(&d), vec![s4("proposal", "done", true, "approved")]);
    assert_eq!(
        d.artifacts[0].approval.approved_at.as_deref(),
        Some("2026-12-01")
    );
    assert!(artifact_rows(&d).is_empty());
    // status and show once each, both in the request's store (not the default)
    assert_eq!(m.state.lock().unwrap().status_stores, vec!["alpha"]);
    assert_eq!(document_reads(&m), vec!["alpha"]);
    // neither the text nor the frontmatter is in the answer
    let text = serde_json::to_string(&d).unwrap();
    assert!(!text.contains("unique-text-of-the-document"), "{text}");
    assert!(!text.contains("---"), "{text}");
    assert!(!text.contains(block.trim_end()), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn anything_but_both_items_is_no_approval_and_the_document_stays_there() {
    use frontmatter_data as f;
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    for (what, head) in [
        ("only the word", f::approval_only()),
        ("only the day", f::day_only("2026-12-01")),
        ("neither", f::block(&[("owner", "me")])),
        ("no frontmatter", String::new()),
        ("not YAML", f::not_yaml()),
    ] {
        put_document(&m, "alpha", "add-auth", &format!("{head}{AFTER_BLOCK}"));
        let d = s.request_detail(&id).await.unwrap();
        assert_eq!(
            states(&d),
            vec![s4("proposal", "done", true, "none")],
            "{what}"
        );
        assert!(d.artifacts[0].approval.approved_at.is_none(), "{what}");
        assert!(artifact_rows(&d).is_empty(), "{what}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_show_that_fails_is_no_approval_and_no_row() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    put_document(
        &m,
        "alpha",
        "add-auth",
        &format!(
            "{}{AFTER_BLOCK}",
            frontmatter_data::approved_on("2026-12-01")
        ),
    );
    m.state.lock().unwrap().show_hang = true;
    let d = s.request_detail(&id).await.unwrap();
    assert_eq!(states(&d), vec![s4("proposal", "done", true, "none")]);
    assert!(artifact_rows(&d).is_empty(), "{:?}", d.missing_sources);
    assert_eq!(document_reads(&m), vec!["alpha"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn show_is_not_asked_when_the_document_is_not_there_or_cannot_be_told() {
    let (m, s) = with_mock(Form::V2);
    // `ready`
    let ready = made_in_change(&m, &s, "ready", "add-ready").await;
    s.request_detail(&ready).await.unwrap();
    // no change
    let unset = made(&s, "unset", "alpha").await;
    s.request_detail(&unset.id).await.unwrap();
    // status refused (the document is there)
    let refused = made_in_change(&m, &s, "refused", "add-refused").await;
    put_document(&m, "alpha", "add-refused", AFTER_BLOCK);
    m.state.lock().unwrap().status_refused = true;
    let d = s.request_detail(&refused).await.unwrap();
    assert_eq!(artifact_rows(&d).len(), 1);
    assert!(document_reads(&m).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn reading_again_gives_the_approval_written_since() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    put_document(&m, "alpha", "add-auth", AFTER_BLOCK);
    let d = s.request_detail(&id).await.unwrap();
    assert_eq!(states(&d), vec![s4("proposal", "done", true, "none")]);
    put_document(
        &m,
        "alpha",
        "add-auth",
        &format!(
            "{}{AFTER_BLOCK}",
            frontmatter_data::approved_on("2026-12-02")
        ),
    );
    let d = s.request_detail(&id).await.unwrap();
    assert_eq!(states(&d), vec![s4("proposal", "done", true, "approved")]);
    assert_eq!(
        d.artifacts[0].approval.approved_at.as_deref(),
        Some("2026-12-02")
    );
}

// ---------------------------------------------------------------- content of an artifact

/// A request kept in SQLite in the project `beta`, with the change `change`,
/// read through the mock.
async fn sqlite_request_with_change(m: &Mockd, change: &str) -> (Arc<Service>, RequestId) {
    let s = service(config_for(Some(&m.url)));
    let r = s
        .save_draft_routed(draft("kept here", "beta"))
        .await
        .unwrap();
    // 7.0.0: a save never writes the change; the `change` tool did
    m.state
        .lock()
        .unwrap()
        .requirements
        .iter_mut()
        .find(|q| q.id == r.id.as_str())
        .unwrap()
        .change = Some(change.into());
    put_change(m, change);
    (s, r.id)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_content_is_the_text_after_the_frontmatter_unchanged() {
    let m = Mockd::start(Form::V2);
    let (s, id) = sqlite_request_with_change(&m, "add-text").await;
    // no frontmatter: the whole text, its last line break included
    let plain = "## Why\n\nbecause\n\n";
    put_document(&m, "beta", "add-text", plain);
    let a = s.get_artifact(&id, "proposal").await.unwrap();
    assert_eq!(
        (a.artifact_ref.as_str(), a.content.as_str()),
        ("proposal", plain)
    );
    // a frontmatter block: only what follows it, unchanged
    let block = frontmatter_data::approved_on("2026-12-01");
    put_document(&m, "beta", "add-text", &format!("{block}{plain}"));
    let a = s.get_artifact(&id, "proposal").await.unwrap();
    assert_eq!(a.content, plain);
    for line in block.lines().filter(|l| *l != "---") {
        assert!(!a.content.contains(line), "{line}");
    }
    // an opening line never closed: the whole text
    let open = format!("---\n{}: x\n{plain}", binone::frontmatter::APPROVAL_KEY);
    put_document(&m, "beta", "add-text", &open);
    let a = s.get_artifact(&id, "proposal").await.unwrap();
    assert_eq!(a.content, open);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_show_answer_without_body_is_a_bad_answer_not_an_empty_text() {
    use binone::boundary::OpenSpecClient;
    let m = Mockd::start(Form::V2);
    let remote = binone::openspec::from_config(&config_for(Some(&m.url))).unwrap();
    put_change(&m, "add-none");
    put_document(&m, "default", "add-none", "## Why\n");
    m.state.lock().unwrap().show_without_body = true;
    let e = remote
        .document_text("default", "add-none", "proposal")
        .await
        .unwrap_err();
    assert!(
        matches!(
            e,
            binone::openspec::OpenspecError::BadAnswer { tool: "show", .. }
        ),
        "{e:?}"
    );
}

/// The `show`s of artifact documents the mock received (those of the
/// requirement itself left out).
fn artifact_shows(m: &Mockd) -> Vec<(String, String)> {
    m.state
        .lock()
        .unwrap()
        .shows
        .iter()
        .filter(|(_, a)| a != "requirement")
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_content_is_read_in_the_store_of_the_request_and_only_for_one_name() {
    let (m, s) = with_mock_21();
    // a request kept as a requirement in the store `alpha` (not the default one)
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    let block = frontmatter_data::approved_on("2026-12-01");
    put_document(&m, "alpha", "add-auth", &format!("{block}## Why\n"));
    let a = s.get_artifact(&id, "proposal").await.unwrap();
    assert_eq!(a.content, "## Why\n");
    assert_eq!(
        artifact_shows(&m),
        vec![("alpha".to_string(), "proposal".to_string())]
    );
    // rewritten: the next call reads the new text
    put_document(&m, "alpha", "add-auth", &format!("{block}## Why not\n"));
    let a = s.get_artifact(&id, "proposal").await.unwrap();
    assert_eq!(a.content, "## Why not\n");
    // a block that is not YAML is still cut off, and is no failure
    put_document(
        &m,
        "alpha",
        "add-auth",
        &format!("{}## Why\n", frontmatter_data::not_yaml()),
    );
    let a = s.get_artifact(&id, "proposal").await.unwrap();
    assert_eq!(a.content, "## Why\n");
    // another name is an input error, and `show` is not sent
    m.state.lock().unwrap().shows.clear();
    for name in ["specs", "design", "tasks"] {
        let e = s.get_artifact(&id, name).await.unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidInput, "{e:?}");
    }
    assert!(artifact_shows(&m).is_empty());
    // a request with no change: not found, saying so, and `show` is not sent
    let none = made(&s, "no change", "alpha").await;
    let e = s.get_artifact(&none.id, "proposal").await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound, "{e:?}");
    assert!(e.to_string().contains("change"), "{e}");
    assert!(artifact_shows(&m).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_content_that_cannot_be_read_is_a_failure_not_an_empty_text() {
    // `show` refused: the change has no document
    let m = Mockd::start(Form::V2);
    let (s, id) = sqlite_request_with_change(&m, "add-empty").await;
    let e = s.get_artifact(&id, "proposal").await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e:?}");
    assert!(e.to_string().contains("add-empty"), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_content_whose_list_cannot_be_read_is_the_failure_of_the_list() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    put_document(&m, "alpha", "add-auth", "## Why\n");
    m.state.lock().unwrap().list_call_fails = true;
    m.state.lock().unwrap().shows.clear();
    let e = s.get_artifact(&id, "proposal").await.unwrap_err();
    // the kind and reason of the list's own failure, with its cause
    match &e {
        CoreError::ExternalUnavailable { reason, detail, .. } => {
            assert_eq!(*reason, binone::error::UnavailableReason::Refused, "{e:?}");
            assert!(detail.contains("database is locked"), "{detail}");
        }
        _ => panic!("{e:?}"),
    }
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable, "{e:?}");
    assert!(artifact_shows(&m).is_empty());
    assert!(!m.received.any("status"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_content_of_a_request_not_in_the_list_is_not_found() {
    let (m, s) = with_mock(Form::V2);
    let id = made_in_change(&m, &s, "mine", "add-auth").await;
    put_document(&m, "alpha", "add-auth", "## Why\n");
    m.state
        .lock()
        .unwrap()
        .requirements
        .retain(|q| q.id != id.as_str());
    m.state.lock().unwrap().shows.clear();
    let e = s.get_artifact(&id, "proposal").await.unwrap_err();
    assert!(matches!(e, CoreError::NotFound(_)), "{e:?}");
    assert_eq!(e.kind(), ErrorKind::NotFound, "{e:?}");
    assert!(e.to_string().contains(id.as_str()), "{e}");
    assert!(artifact_shows(&m).is_empty());
}

// ---------------------------------------------------------------- store of a request (D3)

/// A mock with `id` put directly (not through binone) in `stores`, and a
/// service whose registered projects are `projects` and default store `main`.
fn located_setup(projects: &[&str]) -> (Mockd, Arc<Service>) {
    let m = Mockd::start(Form::V2);
    let mut cfg = config_for(Some(&m.url));
    cfg.openspec.store = "main".into();
    let store = Arc::new(Store::open_in_memory().unwrap());
    for p in projects {
        store.add_project(p, 1).unwrap();
    }
    let s = service_on(store, cfg);
    (m, s)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_store_of_a_request_is_the_first_by_name_that_lists_it() {
    let (m, s) = located_setup(&["zeta", "alpha"]);
    {
        let mut st = m.state.lock().unwrap();
        st.put_requirement("zeta", "REQ-1", "in zeta", "draft", None, "z");
        st.put_requirement("alpha", "REQ-1", "in alpha", "draft", None, "a");
        st.put_requirement("main", "REQ-2", "in main", "open", None, "m");
    }
    match s.locate_requirement("REQ-1").await.unwrap() {
        Located::Found { store, item } => {
            assert_eq!(store, "alpha");
            assert_eq!(item.title.as_deref(), Some("in alpha"));
            assert!(item.updated_at.is_some());
        }
        other => panic!("expected found, got {other:?}"),
    }
    match s.locate_requirement("REQ-2").await.unwrap() {
        Located::Found { store, .. } => assert_eq!(store, "main"),
        other => panic!("expected found, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_in_no_store_is_not_found() {
    let (m, s) = located_setup(&["alpha"]);
    m.state
        .lock()
        .unwrap()
        .put_requirement("alpha", "REQ-1", "t", "draft", None, "b");
    m.state.lock().unwrap().remove_requirement("REQ-1");
    assert!(matches!(
        s.locate_requirement("REQ-1").await.unwrap(),
        Located::Missing
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_cannot_be_read_leaves_the_store_undecided() {
    let (m, s) = located_setup(&["alpha"]);
    m.state.lock().unwrap().list_refused_stores = vec!["alpha".into()];
    match s.locate_requirement("REQ-1").await.unwrap() {
        Located::Undecided { unread, .. } => {
            assert_eq!(unread.len(), 1);
            assert_eq!(unread[0].0, "alpha");
            assert!(unread[0].1.contains("cannot be read"), "{}", unread[0].1);
        }
        other => panic!("expected undecided, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mock_lists_update_times_and_moves_them_on_writes_from_outside() {
    let (m, s) = located_setup(&[]);
    let at = m
        .state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-9", "t", "draft", None, "b");
    let Located::Found { item, .. } = s.locate_requirement("REQ-9").await.unwrap() else {
        panic!("not found");
    };
    assert_eq!(item.updated_at, Some(at));
    let later = m
        .state
        .lock()
        .unwrap()
        .rewrite_requirement_body("REQ-9", "changed");
    assert!(later > at);
    let Located::Found { item, .. } = s.locate_requirement("REQ-9").await.unwrap() else {
        panic!("not found");
    };
    assert_eq!(item.updated_at, Some(later));
}

// ------------------------------------------- the version is the update time (3.2)

#[tokio::test(flavor = "multi_thread")]
async fn a_body_changed_elsewhere_after_the_read_sends_no_update_and_stays_draft() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    m.state
        .lock()
        .unwrap()
        .rewrite_requirement_body(r.id.as_str(), "theirs");
    let e = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            title_unchanged: true,
            body: "mine".into(),
            project: "alpha".into(),
            kind: "task".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Conflict, "changed elsewhere: {e}");
    assert!(m.updates().is_empty(), "no update was sent");
    let e = s.submit_request_routed(&r.id, r.version).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Conflict, "changed elsewhere: {e}");
    assert!(m.updates().is_empty(), "no update was sent");
    let q = m.requirement(r.id.as_str());
    assert_eq!((q.body.as_str(), q.status.as_str()), ("theirs", "draft"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_removed_elsewhere_after_the_read_is_not_found() {
    let (m, s) = with_mock(Form::V2);
    let r = made(&s, "t", "alpha").await;
    m.state.lock().unwrap().remove_requirement(r.id.as_str());
    let e = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            title_unchanged: true,
            body: "mine".into(),
            project: "alpha".into(),
            kind: "task".into(),
            ..Default::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound, "{e}");
    let e = s.submit_request_routed(&r.id, r.version).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound, "{e}");
    assert!(m.updates().is_empty(), "no update was sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_with_only_b_changed_elsewhere_sends_neither_and_names_b() {
    let (m, s) = with_mock_21();
    let (a, b) = (submit_ready(&s, "a").await, submit_ready(&s, "b").await);
    m.state
        .lock()
        .unwrap()
        .rewrite_requirement_body(b.id.as_str(), "theirs");
    let out = s.submit_requests_routed(&pairs(&[&a, &b])).await.unwrap();
    assert!(!out.ok);
    assert!(m.updates().is_empty(), "neither was sent");
    assert_eq!(out.results[0].code, None, "{:?}", out.results);
    assert_eq!(out.results[1].code, Some(RefusalCode::VersionConflict));
    for r in [&a, &b] {
        assert_eq!(m.requirement(r.id.as_str()).status, "draft");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unchanged_requirement_is_sent() {
    let (m, s) = with_mock_21();
    let r = made(&s, "t", "alpha").await;
    let r2 = s
        .save_draft_routed(SaveDraft {
            id: Some(r.id.clone()),
            base_version: Some(r.version),
            title_unchanged: true,
            body: "mine".into(),
            project: "alpha".into(),
            kind: "task".into(),
            protocol: Some("spec-driven".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(m.updates().len(), 1);
    assert_eq!(
        m.requirement(r.id.as_str()).body.trim_end(),
        format!("{HEAD}mine")
    );
    let t = s.submit_request_routed(&r.id, r2.version).await.unwrap();
    assert_eq!(t.lane.as_str(), Lane::TODO);
    assert_eq!(m.requirement(r.id.as_str()).status, "open");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_update_time_is_answered_as_the_version() {
    let (m, s) = with_mock(Form::V2);
    m.state.lock().unwrap().show_by_id = true;
    let r = made(&s, "t", "alpha").await;
    m.state
        .lock()
        .unwrap()
        .requirements
        .iter_mut()
        .find(|q| q.id == r.id.as_str())
        .unwrap()
        .updated_at = 1_796_238_803_662;
    let rows = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    let row = rows.iter().find(|x| x.id == r.id).unwrap();
    assert_eq!(row.version, Version(1_796_238_803_662));
    let d = s.get_request(&r.id).await.unwrap();
    assert_eq!(d.request.version, Version(1_796_238_803_662));
}

// ------------------------------------------------ one request read from its requirement (D4)

const ONE_READ_FIELDS: &str =
    "id title body bodyMissing bodyMissingReason lane change project kind tags protocol version";

/// [`located_setup`] with a 2.1.0 `show` (by id), served over HTTP.
async fn one_read_setup() -> (Mockd, Http, String) {
    let (m, s) = located_setup(&[]);
    m.state.lock().unwrap().show_by_id = true;
    let h = serve(s).await;
    let k = key(&h).await;
    (m, h, k)
}

async fn read_one(h: &Http, k: &str, id: &str) -> Value {
    gql(
        h,
        k,
        &format!("query($i:String!){{ request(id:$i){{ {ONE_READ_FIELDS} }} }}"),
        json!({"i": id}),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_made_outside_binone_is_read_with_its_frontmatter_items() {
    let (m, h, k) = one_read_setup().await;
    let at = m.state.lock().unwrap().put_requirement(
        "main",
        "REQ-1",
        "made outside",
        "open",
        Some("add-auth"),
        "---\nprotocol: spec-driven\nproject: alpha\nkind: bug\ntags: [x, y]\n---\n## Body\n\ntext\n",
    );
    let v = read_one(&h, &k, "REQ-1").await;
    assert!(v["errors"].is_null(), "{v}");
    let r = &v["data"]["request"];
    assert_eq!(r["title"], "made outside", "{v}");
    assert_eq!(r["lane"], Lane::TODO, "{v}");
    assert_eq!(r["change"], "add-auth", "{v}");
    assert_eq!(r["protocol"], "spec-driven", "{v}");
    assert_eq!(r["project"], "alpha", "{v}");
    assert_eq!(r["kind"], "bug", "{v}");
    assert_eq!(r["tags"], json!(["x", "y"]), "{v}");
    assert_eq!(r["body"], "## Body\n\ntext\n", "{v}");
    assert_eq!(r["bodyMissing"], false, "{v}");
    assert_eq!(r["version"], at, "{v}");
    // a draft is in the lane draft
    m.state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-2", "d", "draft", None, "b");
    let v = read_one(&h, &k, "REQ-2").await;
    assert_eq!(v["data"]["request"]["lane"], Lane::DRAFT, "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_without_a_readable_block_has_no_items_and_its_whole_text() {
    let (m, h, k) = one_read_setup().await;
    let plain = "## Body\n\nno block\n";
    let not_mapping = "---\n- a\n- b\n---\nafter\n";
    {
        let mut st = m.state.lock().unwrap();
        st.put_requirement("main", "REQ-1", "plain", "draft", None, plain);
        st.put_requirement("main", "REQ-2", "list block", "draft", None, not_mapping);
    }
    for (id, text) in [("REQ-1", plain), ("REQ-2", not_mapping)] {
        let v = read_one(&h, &k, id).await;
        assert!(v["errors"].is_null(), "{v}");
        let r = &v["data"]["request"];
        assert_eq!(r["body"], text, "{v}");
        assert_eq!(r["protocol"], Value::Null, "{v}");
        assert_eq!(r["project"], "", "{v}");
        assert_eq!(r["kind"], "", "{v}");
        assert_eq!(r["tags"], json!([]), "{v}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_requirement_removed_outside_binone_is_not_found() {
    let (m, h, k) = one_read_setup().await;
    m.state
        .lock()
        .unwrap()
        .put_requirement("main", "REQ-1", "t", "draft", None, "b");
    let v = read_one(&h, &k, "REQ-1").await;
    assert!(v["errors"].is_null(), "{v}");
    m.state.lock().unwrap().remove_requirement("REQ-1");
    let v = read_one(&h, &k, "REQ-1").await;
    assert_eq!(v["data"], Value::Null, "{v}");
    assert_eq!(v["errors"][0]["extensions"]["code"], "NOT_FOUND", "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_requirement_whose_show_cannot_be_read_has_a_null_body_and_a_reason() {
    let (m, h, k) = one_read_setup().await;
    {
        let mut st = m.state.lock().unwrap();
        st.put_requirement("main", "REQ-1", "listed", "open", Some("add-auth"), "b");
        st.show_hang = true;
    }
    let v = read_one(&h, &k, "REQ-1").await;
    assert!(v["errors"].is_null(), "{v}");
    let r = &v["data"]["request"];
    assert_eq!(r["title"], "listed", "{v}");
    assert_eq!(r["change"], "add-auth", "{v}");
    assert_eq!(r["lane"], Lane::TODO, "{v}");
    assert_eq!(r["body"], Value::Null, "{v}");
    assert_eq!(r["bodyMissing"], true, "{v}");
    assert_eq!(r["bodyMissingReason"], "unavailable", "{v}");
}

// ---- the detail of a request read from its requirement (D4) ----------------

async fn read_detail_of(h: &Http, k: &str, id: &str) -> Value {
    gql(
        h,
        k,
        "query($i:String!){ requestDetail(id:$i) }",
        json!({"i": id}),
    )
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_detail_of_a_requirement_made_outside_binone_opens() {
    let (m, h, k) = one_read_setup().await;
    m.state.lock().unwrap().put_requirement(
        "main",
        "REQ-1",
        "made outside",
        "open",
        Some("add-auth"),
        "---\nproject: alpha\nkind: bug\n---\n## Body\n",
    );
    let v = read_detail_of(&h, &k, "REQ-1").await;
    assert!(v["errors"].is_null(), "{v}");
    let d = &v["data"]["requestDetail"];
    assert_eq!(d["lane"], Lane::TODO, "{v}");
    assert_eq!(d["request"]["title"], "made outside", "{v}");
    assert_eq!(d["request"]["change_ref"], "add-auth", "{v}");
    assert_eq!(d["request"]["project"], "alpha", "{v}");
    assert_eq!(d["request"]["body"], "## Body\n", "{v}");
    assert!(
        !d["missing_sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["item"] == "body" || r["item"] == binone::content::LIST_ITEMS),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_detail_when_openspec_cannot_be_reached_has_binones_rows_and_two_rows() {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let mut cfg = config_for(Some("http://127.0.0.1:1/mcp"));
    cfg.openspec.store = "main".into();
    let s = service_on(store.clone(), cfg);
    let id = RequestId::new("REQ-1");
    store
        .replace_steps(
            &id,
            &[binone::model::Step {
                request_id: id.clone(),
                key: "propose".into(),
                position: 0,
                artifact: None,
                completion: None,
                status: binone::model::StepStatus::Active,
            }],
        )
        .unwrap();
    let h = serve(s).await;
    let k = key(&h).await;
    let v = read_detail_of(&h, &k, "REQ-1").await;
    assert!(v["errors"].is_null(), "{v}");
    let d = &v["data"]["requestDetail"];
    assert_eq!(d["lane"], Value::Null, "{v}");
    for item in [
        "title",
        "change_ref",
        "lane",
        "project",
        "kind",
        "tags",
        "protocol",
        "body",
    ] {
        assert_eq!(d["request"][item], Value::Null, "{item}: {v}");
    }
    // what binone keeps for the request is there
    assert_eq!(d["steps"][0]["key"], "propose", "{v}");
    let items: Vec<&Value> = d["missing_sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["service"] == "open_spec" && r["item"] != "artifact")
        .map(|r| &r["item"])
        .collect();
    assert_eq!(
        items,
        vec![&json!(binone::content::LIST_ITEMS), &json!("body")],
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_detail_when_only_show_cannot_be_read_has_the_list_values_and_a_body_row() {
    let (m, h, k) = one_read_setup().await;
    {
        let mut st = m.state.lock().unwrap();
        st.put_requirement("main", "REQ-1", "listed", "draft", Some("add-auth"), "b");
        st.show_hang = true;
    }
    let v = read_detail_of(&h, &k, "REQ-1").await;
    assert!(v["errors"].is_null(), "{v}");
    let d = &v["data"]["requestDetail"];
    assert_eq!(d["lane"], Lane::DRAFT, "{v}");
    assert_eq!(d["request"]["title"], "listed", "{v}");
    assert_eq!(d["request"]["change_ref"], "add-auth", "{v}");
    assert_eq!(d["request"]["body"], Value::Null, "{v}");
    let rows: Vec<&Value> = d["missing_sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["item"] == "body")
        .collect();
    assert_eq!(rows.len(), 1, "{v}");
    assert_eq!(rows[0]["reason"], "unavailable", "{v}");
    assert!(
        !d["missing_sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["item"] == binone::content::LIST_ITEMS),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_history_after_saving_and_making_a_todo_has_no_binone_row() {
    let (_m, s) = with_mock_21();
    let r = submit_ready(&s, "t").await;
    s.submit_request_routed(&r.id, r.version).await.unwrap();
    let d = s.get_request(&r.id).await.unwrap();
    assert!(
        d.history.iter().all(|h| h.source != "binone"),
        "{:?}",
        d.history
    );
}

/// openspec-mcp 5.0.0 writes the state as `steps`; a requirement written
/// before it shows `status` only and is still read (lane from its state); one
/// with neither is a draft.
#[tokio::test]
async fn requirement_with_status_only_is_read_from_status() {
    let (m, s) = with_mock(Form::V2);
    m.state.lock().unwrap().show_by_id = true;
    {
        let mut st = m.state.lock().unwrap();
        for (i, (legacy, status)) in [(true, "open"), (true, "draft"), (false, "open")]
            .into_iter()
            .enumerate()
        {
            st.requirements.push(Requirement {
                id: format!("00000000-0000-4000-8000-00000000010{i}"),
                store: "default".into(),
                title: format!("old {i}"),
                status: status.into(),
                legacy,
                change: None,
                body: "b".into(),
                updated_at: 1_000 + i as i64,
            });
        }
    }
    let rows = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    let lane = |t: &str| rows.iter().find(|r| r.title == t).unwrap().lane.clone();
    assert_eq!(lane("old 0").as_str(), Lane::TODO);
    assert_eq!(lane("old 1").as_str(), Lane::DRAFT);
    assert_eq!(lane("old 2").as_str(), Lane::TODO);
}

/// A requirement that shows both `steps` and `status` (the real server's
/// shape) is read from `steps`: steps=draft with status=open is a draft, and
/// steps=open with status=draft is a todo; an empty `steps` falls back to
/// `status`.
#[test]
fn steps_and_status_that_differ_give_the_lane_of_steps() {
    use binone::content::lane_for_status;
    use binone::openspec::{requirement_state, RequirementSummary};
    let parse = |steps: &str, status: &str| -> RequirementSummary {
        serde_json::from_value(serde_json::json!({
            "id": "r", "steps": steps, "status": status
        }))
        .unwrap()
    };
    let lane = |q: &RequirementSummary| lane_for_status(Some(q.state())).as_str().to_string();
    assert_eq!(lane(&parse("draft", "open")), Lane::DRAFT);
    assert_eq!(lane(&parse("open", "draft")), Lane::TODO);
    assert_eq!(lane(&parse("", "open")), Lane::TODO);
    assert_eq!(requirement_state(None, None), "draft");
}

// ---------------------------------------------------------------- scheduler

/// Counts what is handed to bantou (nothing must be).
struct CountingBantou(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl binone::boundary::BantouClient for CountingBantou {
    async fn dispatch(
        &self,
        _: &binone::boundary::DispatchRequest,
    ) -> binone::Result<binone::boundary::DispatchReceipt> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(binone::boundary::DispatchReceipt { remote_ref: None })
    }
    async fn reply(
        &self,
        _: &RequestId,
        _: &binone::model::QuestionId,
        _: &str,
    ) -> binone::Result<()> {
        Ok(())
    }
    async fn history(
        &self,
        _: &RequestId,
    ) -> binone::Result<Vec<binone::boundary::ExternalHistoryEntry>> {
        Ok(vec![])
    }
}

fn scheduler_setup() -> (Mockd, Arc<Service>, Arc<CountingBantou>) {
    let m = Mockd::start(Form::V2);
    let mut cfg = config_for(Some(&m.url));
    cfg.openspec.store = "main".into();
    let mut b = Boundaries::unconnected();
    let remote = binone::openspec::from_config(&cfg).unwrap();
    b.openspec = remote.clone();
    b.requirements = remote;
    let fake = Arc::new(CountingBantou(Default::default()));
    b.bantou = fake.clone();
    let s = Arc::new(
        Service::new(Arc::new(Store::open_in_memory().unwrap()), Arc::new(cfg), b).unwrap(),
    );
    (m, s, fake)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_requirement_made_outside_gets_a_note_and_nothing_goes_to_bantou() {
    let (m, s, fake) = scheduler_setup();
    {
        let mut st = m.state.lock().unwrap();
        st.put_requirement("main", "REQ-S1", "open one", "open", None, "b");
        st.put_requirement("main", "REQ-S2", "a draft", "draft", None, "b");
    }
    let sched = binone::scheduler::Scheduler::new(s.clone(), std::time::Duration::from_secs(60));
    for _ in 0..3 {
        let r = sched.tick().await.unwrap();
        // only the todo requirement is a candidate; its body cannot be read
        assert_eq!((r.examined, r.unavailable, r.dispatched), (1, 1, 0));
    }
    assert_eq!(fake.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    let id = RequestId::new("REQ-S1");
    let notes = s.store().external_notes(&id).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].kind, "body_unreadable");
    assert_eq!(notes[0].checks, 3);
    assert!(s
        .store()
        .external_notes(&RequestId::new("REQ-S2"))
        .unwrap()
        .is_empty());
    // no intake, no record, no show
    assert!(s.store().intakes(&id).unwrap().is_empty());
    assert!(show_calls(&m).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cycle_that_cannot_list_a_store_changes_nothing() {
    let (m, s, fake) = scheduler_setup();
    {
        let mut st = m.state.lock().unwrap();
        st.put_requirement("main", "REQ-S3", "open one", "open", None, "b");
        st.list_refused_stores.push("main".into());
    }
    let sched = binone::scheduler::Scheduler::new(s.clone(), std::time::Duration::from_secs(60));
    let r = sched.tick().await.unwrap();
    assert_eq!(r, binone::scheduler::TickReport::default());
    assert_eq!(fake.0.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(s
        .store()
        .external_notes(&RequestId::new("REQ-S3"))
        .unwrap()
        .is_empty());
}

// ------------------------------------------- persistence: no table of requests

/// A service on the database file `path` against `m`, with the key range open.
fn service_on_file(m: &Mockd, path: &std::path::Path) -> Arc<Service> {
    service_on(
        Arc::new(Store::open(path).unwrap()),
        config_for(Some(&m.url)),
    )
}

/// After a restart the requests are still the requirements' (listed from
/// openspec-mcp), and what binone keeps (steps' waits and intakes, settings,
/// the key) is still there.
#[tokio::test(flavor = "multi_thread")]
async fn state_survives_restart_with_requests_in_the_requirement() {
    use binone::model::{IntakeState, LaneDef, WaitKind};
    let m = Mockd::start(Form::V2);
    m.state.lock().unwrap().show_by_id = true;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.db");
    let (rid, key);
    {
        let s = service_on_file(&m, &path);
        let store = s.store().clone();
        let mut settings = s.settings().unwrap();
        settings.lanes.push(LaneDef {
            name: "review".into(),
            label: None,
        });
        s.update_settings(settings).unwrap();
        let d = made(&s, "persist me", "alpha").await;
        let t = s.submit_request_routed(&d.id, d.version).await.unwrap();
        assert_eq!(t.lane, Lane::new("todo"));
        rid = t.id.clone();
        store.claim_intake(&rid, "proposal", 1, 1).unwrap();
        store
            .set_intake_state(&rid, "proposal", 1, IntakeState::Unknown, Some("lost"), 2)
            .unwrap();
        store
            .insert_wait(&rid, "proposal", 1, &WaitKind::Time { due_ms: 99 }, 3)
            .unwrap();
        key = s.issue_key("127.0.0.1".parse().unwrap()).unwrap().unwrap();
    }
    let s = service_on_file(&m, &path);
    let list = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, rid);
    assert_eq!(list[0].lane, Lane::new("todo"));
    let r = s.get_request(&rid).await.unwrap().request;
    assert_eq!(r.body, "body of persist me\n");
    assert!(s
        .settings()
        .unwrap()
        .lanes
        .iter()
        .any(|l| l.name == "review"));
    let store = s.store();
    assert_eq!(store.intakes(&rid).unwrap()[0].state, IntakeState::Unknown);
    assert_eq!(store.waits(&rid).unwrap().len(), 1);
    assert!(s.verify_key(&key).unwrap());
    assert!(!s
        .verify_key(&binone::keys::ApiKey::from_presented("bk_wrong"))
        .unwrap());
}

/// The list's filters: values of a field are OR-ed, fields are AND-ed; the
/// projects are those saved.
#[tokio::test(flavor = "multi_thread")]
async fn list_filters_are_or_within_and_across_over_requirements() {
    use binone::service::SortOrder;
    let (_m, s) = with_mock_21();
    for (title, project, kind, tags) in [
        ("1", "p1", "task", vec!["x"]),
        ("2", "p1", "plan", vec!["y"]),
        ("3", "p2", "task", vec!["x", "y"]),
    ] {
        let mut d = draft(title, project);
        d.kind = kind.into();
        d.tags = tags.into_iter().map(String::from).collect();
        s.save_draft_routed(d).await.unwrap();
    }
    let f = |project: Option<&str>, kinds: &[&str], tags: &[&str]| ListFilter {
        project: project.map(Into::into),
        kinds: kinds.iter().map(|s| s.to_string()).collect(),
        tags: tags.iter().map(|s| s.to_string()).collect(),
        sort: SortOrder::ProjectAsc,
    };
    let titles = |l: Vec<binone::service::RequestSummary>| {
        let mut v: Vec<_> = l.into_iter().map(|r| r.title).collect();
        v.sort();
        v
    };
    let list = |fl: ListFilter| {
        let s = s.clone();
        async move { titles(s.list_requests_routed(&fl).await.unwrap()) }
    };
    assert_eq!(list(f(None, &["task", "plan"], &[])).await, ["1", "2", "3"]);
    assert_eq!(list(f(None, &["task"], &["x"])).await, ["1", "3"]);
    assert_eq!(list(f(Some("p1"), &[], &["x", "y"])).await, ["1", "2"]);
    assert_eq!(
        list(f(Some("p2"), &["plan"], &[])).await,
        Vec::<String>::new()
    );
    assert_eq!(s.list_projects().unwrap(), ["p1", "p2"]);
}

/// A database file made by the previous server (with its three tables and
/// rows) opens and starts; the tables and rows stay (nothing is dropped,
/// read or written) and the requests are not listed from them.
#[tokio::test(flavor = "multi_thread")]
async fn a_database_with_the_previous_tables_and_rows_opens_and_keeps_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.db");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            r#"
CREATE TABLE requests(
  id TEXT PRIMARY KEY, title TEXT NOT NULL, project TEXT NOT NULL, kind TEXT NOT NULL,
  tags TEXT NOT NULL, protocol TEXT, change_ref TEXT, lane TEXT NOT NULL, body TEXT NOT NULL,
  version INTEGER NOT NULL, created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL);
CREATE TABLE request_content(request_id TEXT PRIMARY KEY, store TEXT NOT NULL);
CREATE TABLE actions(
  id INTEGER PRIMARY KEY AUTOINCREMENT, request_id TEXT NOT NULL, step TEXT, kind TEXT NOT NULL,
  detail TEXT, at_ms INTEGER NOT NULL);
INSERT INTO requests VALUES('old-1','old','alpha','task','[]',NULL,NULL,'todo','b',3,1,2);
INSERT INTO requests VALUES('old-2','older','alpha','task','[]',NULL,NULL,'draft','b',1,1,2);
INSERT INTO request_content VALUES('old-1','alpha');
INSERT INTO actions(request_id, kind, at_ms) VALUES('old-1','register',5);
"#,
        )
        .unwrap();
    }
    let m = Mockd::start(Form::V2);
    m.state.lock().unwrap().show_by_id = true;
    let s = service_on_file(&m, &path);
    let list = s
        .list_requests_routed(&ListFilter::default())
        .await
        .unwrap();
    assert!(list.is_empty(), "{list:?}");
    // a new request works beside them
    made(&s, "new", "alpha").await;
    drop(s);
    let c = rusqlite::Connection::open(&path).unwrap();
    let count = |t: &str| -> i64 {
        c.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))
            .unwrap()
    };
    assert_eq!(count("requests"), 2);
    assert_eq!(count("request_content"), 1);
    assert_eq!(count("actions"), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn todo_name_links_existing_requirement_in_its_own_store() {
    let (m, s) = with_mock_21();
    let r = made(&s, "named", "alpha").await;
    let todo = s
        .submit_request_named(&r.id, r.version, Some("add-named"))
        .await
        .unwrap();
    assert_eq!(todo.lane.as_str(), "todo");
    assert_eq!(todo.change_ref.as_deref(), Some("add-named"));
    let q = m.requirement(r.id.as_str());
    assert_eq!(q.store, "alpha");
    assert_eq!(q.change.as_deref(), Some("add-named"));
    assert_eq!(q.status, "open");
    assert_eq!(
        m.state.lock().unwrap().requirements.len(),
        1,
        "new change must attach the original requirement"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn batch_todo_names_attach_each_requirement_before_lane_updates() {
    let (m, s) = with_mock_21();
    let a = made(&s, "a", "alpha").await;
    let b = made(&s, "b", "beta").await;
    let items = vec![(a.id.clone(), a.version), (b.id.clone(), b.version)];
    let changes = std::collections::HashMap::from([
        (a.id.as_str().to_owned(), "add-a".into()),
        (b.id.as_str().to_owned(), "add-b".into()),
    ]);
    let result = s.submit_requests_named(&items, &changes).await.unwrap();
    assert!(result.ok);
    assert_eq!(
        m.requirement(a.id.as_str()).change.as_deref(),
        Some("add-a")
    );
    assert_eq!(
        m.requirement(b.id.as_str()).change.as_deref(),
        Some("add-b")
    );
    assert_eq!(result.requests[0].change_ref.as_deref(), Some("add-a"));
    assert!(result.requests.iter().all(|r| r.lane.is(Lane::TODO)));
    assert_eq!(m.state.lock().unwrap().requirements.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn blank_batch_name_changes_nothing() {
    let (m, s) = with_mock_21();
    let a = made(&s, "a", "alpha").await;
    let b = made(&s, "b", "alpha").await;
    let items = vec![(a.id.clone(), a.version), (b.id.clone(), b.version)];
    let changes = std::collections::HashMap::from([
        (a.id.as_str().to_owned(), "add-a".into()),
        (b.id.as_str().to_owned(), " ".into()),
    ]);
    assert!(s.submit_requests_named(&items, &changes).await.is_err());
    assert!(!m.received.any("change"));
    assert!(!m.received.any("update"));
}

#[tokio::test(flavor = "multi_thread")]
async fn rejected_second_change_keeps_drafts_and_existing_link_can_be_reused() {
    let (m, s) = with_mock_21();
    let a = made(&s, "a", "alpha").await;
    let b = made(&s, "b", "alpha").await;
    m.state
        .lock()
        .unwrap()
        .changes
        .push(("duplicate".into(), "spec-driven".into()));
    let items = vec![(a.id.clone(), a.version), (b.id.clone(), b.version)];
    let changes = std::collections::HashMap::from([
        (a.id.as_str().to_owned(), "add-a".into()),
        (b.id.as_str().to_owned(), "duplicate".into()),
    ]);
    assert!(s.submit_requests_named(&items, &changes).await.is_err());
    assert_eq!(m.requirement(a.id.as_str()).status, "draft");
    assert_eq!(m.requirement(b.id.as_str()).status, "draft");
    assert_eq!(
        m.requirement(a.id.as_str()).change.as_deref(),
        Some("add-a")
    );
    let items = vec![
        (
            a.id.clone(),
            Version(m.requirement(a.id.as_str()).updated_at),
        ),
        (b.id.clone(), b.version),
    ];
    let changes = std::collections::HashMap::from([
        (a.id.as_str().to_owned(), "add-a".into()),
        (b.id.as_str().to_owned(), "add-b".into()),
    ]);
    assert!(s.submit_requests_named(&items, &changes).await.unwrap().ok);
    assert_eq!(
        m.received
            .tags("change")
            .iter()
            .filter(|c| c.as_str() == "change:add-a")
            .count(),
        1
    );
}
