use async_trait::async_trait;
use binone::boundary::*;
use binone::config::Config;
use binone::error::{CoreError, ErrorKind, ExternalService};
use binone::model::*;
use binone::scheduler::Scheduler;
use binone::service::*;
use binone::store::Store;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn svc_with(store: Arc<Store>, cfg: Config, b: Boundaries) -> Arc<Service> {
    Arc::new(Service::new(store, Arc::new(cfg), b).unwrap())
}

fn svc() -> Arc<Service> {
    svc_with(
        Arc::new(Store::open_in_memory().unwrap()),
        Config::default(),
        Boundaries::unconnected(),
    )
}

fn draft(title: &str) -> SaveDraft {
    SaveDraft {
        title: title.into(),
        project: "proj".into(),
        kind: "task".into(),
        tags: vec!["a".into(), "b".into()],
        protocol: Some("spec-driven".into()),
        body: "# body\n\nMarkdown **kept** as is".into(),
        ..Default::default()
    }
}

// (g) unconnected boundaries are distinguishable; scheduler does not advance
#[tokio::test]
async fn unconnected_boundaries_and_scheduler() {
    let s = svc();
    // binone keeps no row of a request: any id is only a name
    let d = RequestId::generate();
    let t = RequestId::generate();

    // errors are the "unavailable / not connected" kind, not empty results
    // reading an artifact: not connected, nothing is sent
    let e = s.get_artifact(&t, "proposal").await.unwrap_err();
    assert!(is_openspec_not_connected(&e), "{e:?}");
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable);
    assert_eq!(
        s.register_conversation(&t, "c1").await.unwrap_err().kind(),
        ErrorKind::ExternalUnavailable
    );
    assert_eq!(
        s.relay_memory("recall", serde_json::json!({}))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::ExternalUnavailable
    );
    // detail shows what is missing; bantou's history is not "0 entries"
    // silently. openspec-mcp has no history, so it is not read for it; its
    // rows are those of the request it cannot draw (title, status, change and
    // body).
    let detail = s.get_request(&t).await.unwrap();
    let missing: Vec<_> = detail
        .missing_sources
        .iter()
        .map(|m| (m.service, m.item.clone()))
        .collect();
    assert_eq!(
        missing,
        vec![
            (ExternalService::Bantou, None),
            (
                ExternalService::OpenSpec,
                Some(binone::content::LIST_ITEMS.to_string())
            ),
            (
                ExternalService::OpenSpec,
                Some(binone::content::BODY_ITEM.to_string())
            ),
        ]
    );
    assert!(detail
        .missing_sources
        .iter()
        .all(|m| m.kind == ErrorKind::ExternalUnavailable));
    // the history is bantou's only: binone's own record of operations is not in it
    assert!(detail.history.iter().all(|h| h.source != "binone"));
    assert!(detail.history.is_empty());

    // scheduler: with no endpoint a cycle lists nothing and changes nothing
    let sched = Scheduler::new(s.clone(), Duration::from_secs(60));
    for _ in 0..3 {
        let rep = sched.tick().await.unwrap();
        assert_eq!(rep, binone::scheduler::TickReport::default());
    }
    let store = s.store();
    assert!(store.intakes(&t).unwrap().is_empty());
    assert!(store.external_notes(&t).unwrap().is_empty());
    assert!(store.external_notes(&d).unwrap().is_empty());
}

/// The two reads of openspec-mcp a request's detail uses say "not connected"
/// (never an empty status or an empty document) when no endpoint is set.
#[tokio::test]
async fn unconnected_reads_of_a_change_say_not_connected() {
    use binone::openspec::OpenspecError;
    let b = Boundaries::unconnected();
    let not_connected =
        |e: OpenspecError| matches!(&e, OpenspecError::Unavailable(m) if m == "no endpoint is set");
    let e = b.openspec.change_status("default", "c1").await.unwrap_err();
    assert!(not_connected(e.clone()), "{e:?}");
    assert_eq!(e.kind(), "external_unavailable");
    let e = b
        .openspec
        .document_text("default", "c1", "proposal")
        .await
        .unwrap_err();
    assert!(not_connected(e.clone()), "{e:?}");
    assert_eq!(e.kind(), "external_unavailable");
}

/// True when `e` is "openspec-mcp is not connected".
fn is_openspec_not_connected(e: &CoreError) -> bool {
    matches!(
        e,
        CoreError::ExternalUnavailable {
            service: ExternalService::OpenSpec,
            reason: binone::error::UnavailableReason::NotConnected,
            ..
        }
    )
}

/// Without an openspec-mcp endpoint a draft (new or edited) is not saved,
/// and no request row is added to binone's database.
#[tokio::test]
async fn unconnected_save_draft_fails_and_keeps_nothing() {
    let s = svc();
    let e = s.save_draft_routed(draft("new")).await.unwrap_err();
    assert!(is_openspec_not_connected(&e), "{e:?}");
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable);
    assert!(e.to_string().contains("not_connected"), "{e}");
    let mut edit = draft("edit");
    edit.id = Some(RequestId::new("r-1"));
    edit.base_version = Some(Version(1));
    let e = s.save_draft_routed(edit).await.unwrap_err();
    assert!(is_openspec_not_connected(&e), "{e:?}");
}

/// Without an openspec-mcp endpoint the list, the todo change (one, many,
/// and its check) and the artifact read fail with "not connected", and no
/// request changes.
#[tokio::test]
async fn unconnected_list_todo_change_and_artifact_fail_and_change_nothing() {
    let s = svc();
    let d = RequestId::generate();
    let v = Version(1);
    let not_connected = |e: CoreError| {
        assert!(is_openspec_not_connected(&e), "{e:?}");
        assert_eq!(e.kind(), ErrorKind::ExternalUnavailable);
        assert!(e.to_string().contains("not_connected"), "{e}");
    };
    not_connected(
        s.list_requests_routed(&ListFilter::default())
            .await
            .unwrap_err(),
    );
    not_connected(s.check_submit_routed(&d, v).await.unwrap_err());
    not_connected(s.submit_request_routed(&d, v).await.unwrap_err());
    not_connected(
        s.submit_requests_routed(&[(d.clone(), v)])
            .await
            .unwrap_err(),
    );
    not_connected(s.get_artifact(&d, "proposal").await.unwrap_err());
}

/// Without an endpoint the detail of a request does not fail: it gives what
/// binone keeps (the steps), the rows of the title, status and change and of
/// the body (each saying there is no endpoint), and no lane (D4).
#[tokio::test]
async fn unconnected_detail_gives_steps_and_the_rows_of_what_it_cannot_draw() {
    let s = svc();
    let t = RequestId::generate();
    let step = Step {
        request_id: t.clone(),
        key: "write".into(),
        position: 0,
        artifact: None,
        completion: None,
        status: StepStatus::Active,
    };
    s.store()
        .replace_steps(&t, std::slice::from_ref(&step))
        .unwrap();
    let d = s.request_detail(&t).await.unwrap();
    assert_eq!(d.steps.len(), 1);
    assert_eq!(d.steps[0].key, "write");
    assert_eq!(d.lane, None);
    assert!(d.request.body_missing);
    for item in [binone::content::LIST_ITEMS, binone::content::BODY_ITEM] {
        let row = d
            .missing_sources
            .iter()
            .find(|m| m.item.as_deref() == Some(item))
            .unwrap_or_else(|| panic!("no row of {item}: {:?}", d.missing_sources));
        assert_eq!(row.service, ExternalService::OpenSpec);
        assert_eq!(row.kind, ErrorKind::ExternalUnavailable);
        assert!(row.detail.contains("not_connected"), "{}", row.detail);
    }
}

/// Without an endpoint the server info says requirement, not supported,
/// and why.
#[tokio::test]
async fn unconnected_server_info_says_requirement_and_not_connected() {
    let c = svc().content_info().await;
    assert_eq!(c.backend, binone::content::ContentBackend::Requirement);
    assert!(!c.supported);
    assert!(c.missing_tools.is_empty());
    assert!(c.detail.unwrap().contains("not_connected"));
}

struct FakeBantou {
    sent: AtomicUsize,
    mode: &'static str,
}

#[async_trait]
impl BantouClient for FakeBantou {
    async fn dispatch(&self, _: &DispatchRequest) -> binone::Result<DispatchReceipt> {
        self.sent.fetch_add(1, Ordering::SeqCst);
        match self.mode {
            "ok" => Ok(DispatchReceipt {
                remote_ref: Some("task-1".into()),
            }),
            _ => Err(CoreError::ExternalOutcomeUnknown {
                service: ExternalService::Bantou,
                detail: "connection reset".into(),
            }),
        }
    }
    async fn reply(&self, _: &RequestId, _: &QuestionId, _: &str) -> binone::Result<()> {
        Err(CoreError::ExternalOutcomeUnknown {
            service: ExternalService::Bantou,
            detail: "timeout".into(),
        })
    }
    async fn history(&self, _: &RequestId) -> binone::Result<Vec<ExternalHistoryEntry>> {
        Ok(vec![])
    }
}

fn with_bantou(mode: &'static str) -> (Arc<Service>, Arc<FakeBantou>) {
    let fake = Arc::new(FakeBantou {
        sent: AtomicUsize::new(0),
        mode,
    });
    let mut b = Boundaries::unconnected();
    b.bantou = fake.clone();
    (
        svc_with(
            Arc::new(Store::open_in_memory().unwrap()),
            Config::default(),
            b,
        ),
        fake,
    )
}

#[test]
fn approval_is_applied_once_against_the_current_version() {
    // the request has no row of binone's table: the wait alone decides
    let s = svc();
    let t = binone::model::RequestId::generate();
    s.store()
        .insert_wait(
            &t,
            "proposal",
            1,
            &WaitKind::Approval {
                proposal_ref: "proposal".into(),
                proposal_version: 2,
            },
            1,
        )
        .unwrap();
    let mk = |v, d| DecideApproval {
        request_id: t.clone(),
        proposal_ref: "proposal".into(),
        proposal_version: v,
        decision: d,
    };
    // old version -> conflict, nothing changes
    assert_eq!(
        s.decide_approval(mk(1, Decision::Approve))
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );
    // blank revision -> invalid
    assert_eq!(
        s.decide_approval(mk(
            2,
            Decision::Revise {
                instruction: " ".into()
            }
        ))
        .unwrap_err()
        .kind(),
        ErrorKind::InvalidInput
    );
    s.decide_approval(mk(2, Decision::Approve)).unwrap();
    // second (e.g. from the other entry point) does not apply again
    assert_eq!(
        s.decide_approval(mk(2, Decision::Approve))
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );
}

#[tokio::test]
async fn unconfirmed_answer_is_not_recorded_as_answered() {
    let (s, _fake) = with_bantou("unknown");
    let t = RequestId::generate();
    let q = Question {
        id: QuestionId::new("q1"),
        request_id: t.clone(),
        step: "proposal".into(),
        text: "which?".into(),
        choices: vec!["A".into(), "B".into()],
        answer: None,
        created_ms: 1,
    };
    s.store().insert_question(&q).unwrap();
    let mk = |c: &str| AnswerQuestion {
        request_id: t.clone(),
        question_id: q.id.clone(),
        choice: c.into(),
    };
    assert_eq!(
        s.answer_question(mk("Z")).await.unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        s.answer_question(mk("A")).await.unwrap_err().kind(),
        ErrorKind::ExternalOutcomeUnknown
    );
    assert!(s
        .store()
        .get_question(&q.id)
        .unwrap()
        .unwrap()
        .answer
        .is_none());
    // unconnected: same, still unanswered
    let s2 = svc();
    let t2 = RequestId::generate();
    s2.store()
        .insert_question(&Question {
            request_id: t2.clone(),
            ..q.clone()
        })
        .unwrap();
    let e = s2
        .answer_question(AnswerQuestion {
            request_id: t2.clone(),
            question_id: q.id.clone(),
            choice: "A".into(),
        })
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::ExternalUnavailable);
    assert!(s2
        .store()
        .get_question(&q.id)
        .unwrap()
        .unwrap()
        .answer
        .is_none());
}

#[test]
fn keys_are_hashed_at_rest_and_ranges_are_enforced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("k.db");
    let mut cfg = Config::default();
    cfg.keys.allowed_ranges = vec!["192.0.2.0/24".into()];
    let s = svc_with(
        Arc::new(Store::open(&path).unwrap()),
        cfg,
        Boundaries::unconnected(),
    );
    assert!(s.issue_key("8.8.8.8".parse().unwrap()).unwrap().is_none());
    let k = s.issue_key("192.0.2.9".parse().unwrap()).unwrap().unwrap();
    drop(s);
    // the plaintext is nowhere in the database file
    let raw = std::fs::read(&path).unwrap();
    assert!(!raw
        .windows(k.expose().len())
        .any(|w| w == k.expose().as_bytes()));
    assert!(!format!("{k:?}").contains(k.expose()));
}

#[test]
fn settings_reject_bad_lanes_and_in_use_lane_removal() {
    let s = svc();
    let mut st = s.settings().unwrap();
    st.lanes.retain(|l| l.name != "todo");
    assert_eq!(
        s.update_settings(st).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    // extra lane is allowed and removable only while unused
    let mut st = s.settings().unwrap();
    st.lanes.push(LaneDef {
        name: "review".into(),
        label: None,
    });
    s.update_settings(st).unwrap();
    assert_eq!(s.get_settings().unwrap().listen_port, binone::DEFAULT_PORT);
    assert_eq!(s.get_agent_mcp_config().path, "/mcp");
}

// A claim left by a process that went down before recording the outcome is
// recovered as "outcome unknown" and never resent.
#[tokio::test]
async fn claimed_intake_is_recovered_as_unknown_and_not_resent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("b.db");
    let rid;
    {
        let store = Arc::new(Store::open(&path).unwrap());
        let s = svc_with(store.clone(), Config::default(), Boundaries::unconnected());
        let _ = &s;
        rid = RequestId::generate();
        // The scheduler claimed the run, then the process went down.
        assert!(store.claim_intake(&rid, FIRST_STEP, 1, 1).unwrap());
        assert_eq!(store.intakes(&rid).unwrap()[0].state, IntakeState::Claimed);
    }
    let fake = Arc::new(FakeBantou {
        sent: AtomicUsize::new(0),
        mode: "ok",
    });
    let mut b = Boundaries::unconnected();
    b.bantou = fake.clone();
    let store = Arc::new(Store::open(&path).unwrap());
    let s = svc_with(store.clone(), Config::default(), b);
    assert_eq!(store.intakes(&rid).unwrap()[0].state, IntakeState::Unknown);
    // Nothing is ever resent: bantou is not handed anything.
    assert_eq!(fake.sent.load(Ordering::SeqCst), 0);
    // A further restart does not touch it again.
    drop(s);
    let s2 = svc_with(store.clone(), Config::default(), Boundaries::unconnected());
    assert_eq!(store.intakes(&rid).unwrap()[0].state, IntakeState::Unknown);
    drop(s2);
}

/// The answer of a request's detail carries `artifacts` (an array), each with
/// its approval; a row of `missing_sources` for an artifact is told apart by
/// its generic `item` and names the artifact in `artifact`.
#[tokio::test]
async fn the_detail_carries_artifacts_and_rows_of_an_artifact() {
    use binone::content::{ARTIFACT_ITEM, BODY_ITEM};
    let s = svc();
    let t = RequestId::generate();
    let mut d = s.get_request(&t).await.unwrap();
    let v = serde_json::to_value(&d).unwrap();
    assert_eq!(v["artifacts"], serde_json::json!([]));

    d.artifacts = vec![
        ArtifactState {
            name: "proposal".into(),
            status: "done".into(),
            present: true,
            approval: Approval::approved("2026-12-01"),
        },
        ArtifactState {
            name: "proposal".into(),
            status: "ready".into(),
            present: false,
            approval: Approval::none(),
        },
    ];
    d.missing_sources = vec![
        MissingSource {
            service: ExternalService::OpenSpec,
            kind: ErrorKind::ExternalUnavailable,
            detail: "refused".into(),
            item: Some(ARTIFACT_ITEM.into()),
            reason: Some(MissingReason::Unreadable),
            artifact: Some("proposal".into()),
        },
        MissingSource {
            service: ExternalService::OpenSpec,
            kind: ErrorKind::NotFound,
            detail: "not returned".into(),
            item: Some(BODY_ITEM.into()),
            reason: Some(MissingReason::NotFound),
            artifact: None,
        },
    ];
    let v = serde_json::to_value(&d).unwrap();
    let a = v["artifacts"].as_array().unwrap();
    assert_eq!(
        a[0],
        serde_json::json!({"name": "proposal", "status": "done", "present": true,
            "approval": {"state": "approved", "approved_at": "2026-12-01"}})
    );
    assert_eq!(
        a[1],
        serde_json::json!({"name": "proposal", "status": "ready", "present": false,
            "approval": {"state": "none"}})
    );
    assert!(a[1]["approval"].get("approved_at").is_none());
    let ms = v["missing_sources"].as_array().unwrap();
    assert_eq!(ms[0]["item"], "artifact");
    assert_eq!(ms[0]["artifact"], "proposal");
    assert_eq!(ms[0]["reason"], "unreadable");
    assert_eq!(MissingReason::Unreadable.as_str(), "unreadable");
    assert_eq!(ms[1]["item"], "body");
    assert!(ms[1].get("artifact").is_none());
    // what is read back is what was sent
    let back: RequestDetail = serde_json::from_value(v).unwrap();
    assert_eq!(back.artifacts, d.artifacts);
}

#[path = "common/frontmatter.rs"]
mod frontmatter_data;

/// D9: approval is read only when both items are there in their form; the
/// body is what follows the block, unchanged.
#[test]
fn the_frontmatter_is_cut_off_and_its_approval_read() {
    use binone::frontmatter::part;
    use frontmatter_data as f;
    let body = "## Why\n\ntext\n";
    let none = Approval::none();

    let p = part(&format!("{}{body}", f::approved_on("2026-12-01")));
    assert_eq!(p.approval, Approval::approved("2026-12-01"));
    assert_eq!(p.approval.state, ApprovalState::Approved);
    assert_eq!(p.body, body);

    for (what, head) in [
        ("only the word", f::approval_only()),
        ("only the day", f::day_only("2026-12-01")),
        ("other items only", f::block(&[("owner", "me")])),
        ("not YAML", f::not_yaml()),
        ("another word", f::with_word("pending", "2026-12-01")),
        (
            "not a day",
            f::with_word(binone::frontmatter::APPROVED_WORD, "12/01/2026"),
        ),
        (
            "a day that does not exist",
            f::with_word(binone::frontmatter::APPROVED_WORD, "2026-02-30"),
        ),
        ("an empty block", "---\n---\n".to_string()),
    ] {
        let p = part(&format!("{head}{body}"));
        assert_eq!(p.approval, none, "{what}");
        assert_eq!(p.body, body, "{what}: the block is cut off");
        assert!(!p.body.contains("---"), "{what}");
    }
    // a leap day exists
    let p = part(&format!("{}{body}", f::approved_on("2028-02-29")));
    assert_eq!(p.approval, Approval::approved("2028-02-29"));

    // no frontmatter: the whole document, no approval
    for text in [
        "## Why\n\n---\n",
        "",
        "no newline at the end",
        "--- \n---\n",
    ] {
        let p = part(text);
        assert_eq!((p.approval.clone(), p.body.as_str()), (none.clone(), text));
    }
    // an opening line never closed: the whole document, no approval
    let open = format!(
        "{}## Why\n",
        f::approved_on("2026-12-01").trim_end_matches("---\n")
    );
    let p = part(&open);
    assert_eq!((p.approval, p.body.as_str()), (none.clone(), open.as_str()));
    // the closing line at the very end: an empty body
    let p = part(&f::approved_on("2026-12-01"));
    assert_eq!(p.body, "");
    // what follows the block keeps its own lines `---`
    let rest = "a\n---\nb\n\n";
    let p = part(&format!("{}{rest}", f::approved_on("2026-12-01")));
    assert_eq!(p.body, rest);
}
