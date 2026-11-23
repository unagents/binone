//! Batch draft -> todo, the dry-run check, and the shape of the refusal.

use binone::boundary::Boundaries;
use binone::config::Config;
use binone::error::{CoreError, ErrorKind, RefusalCode};
use binone::model::*;
use binone::service::*;
use binone::store::Store;
use std::sync::Arc;

fn parts() -> (Arc<Store>, Arc<Service>) {
    let store = Arc::new(Store::open_in_memory().unwrap());
    let svc = Arc::new(
        Service::new(
            store.clone(),
            Arc::new(Config::default()),
            Boundaries::unconnected(),
        )
        .unwrap(),
    );
    (store, svc)
}

fn draft(title: &str, project: &str, protocol: Option<&str>) -> SaveDraft {
    SaveDraft {
        title: title.into(),
        project: project.into(),
        kind: "task".into(),
        protocol: protocol.map(Into::into),
        body: "b".into(),
        ..Default::default()
    }
}

fn good(s: &Service, t: &str) -> Request {
    s.save_draft(draft(t, "p", Some("spec-driven"))).unwrap()
}

fn lane(s: &Service, id: &RequestId) -> String {
    s.list_requests(&ListFilter::default())
        .unwrap()
        .into_iter()
        .find(|r| &r.id == id)
        .unwrap()
        .lane
        .0
}

fn items(rs: &[&Request]) -> Vec<(RequestId, Version)> {
    rs.iter().map(|r| (r.id.clone(), r.version)).collect()
}

#[test]
fn all_pass_all_become_todo_with_one_action_each() {
    let (store, s) = parts();
    let (a, b, c) = (good(&s, "a"), good(&s, "b"), good(&s, "c"));
    let out = s.submit_requests(&items(&[&a, &b, &c])).unwrap();
    assert!(out.ok);
    assert_eq!(out.results.len(), 3);
    assert!(out.results.iter().all(|r| r.ok && r.code.is_none()));
    assert_eq!(out.requests.len(), 3);
    for r in [&a, &b, &c] {
        let now = store.get_request(&r.id).unwrap().unwrap();
        assert_eq!(now.lane.0, "todo");
        assert_eq!(now.version, Version(r.version.0 + 1));
        let acts = store.actions(&r.id).unwrap();
        assert_eq!(acts.len(), 1);
        assert_eq!(acts[0].kind, ActionKind::Register);
    }
}

#[test]
fn one_refused_changes_nothing_and_reports_per_item() {
    let (store, s) = parts();
    let a = good(&s, "a");
    let bad = s.save_draft(draft("", "p", None)).unwrap();
    let c = good(&s, "c");
    let out = s.submit_requests(&items(&[&a, &bad, &c])).unwrap();
    assert!(!out.ok);
    assert!(out.requests.is_empty());
    assert_eq!(out.results.len(), 3);
    assert!(out.results[0].ok && out.results[2].ok);
    let r = &out.results[1];
    assert!(!r.ok);
    assert_eq!(r.code, Some(RefusalCode::Incomplete));
    assert_eq!(r.missing, vec!["title".to_string(), "protocol".to_string()]);
    assert!(!r.message.is_empty());
    for x in [&a, &c] {
        let now = store.get_request(&x.id).unwrap().unwrap();
        assert_eq!(now.lane.0, "draft");
        assert_eq!(now.version, x.version);
        assert!(store.actions(&x.id).unwrap().is_empty());
    }
}

#[test]
fn version_conflict_not_draft_and_not_found_are_distinguished() {
    let (_, s) = parts();
    let a = good(&s, "a");
    let done = good(&s, "d");
    s.submit_request(&done.id, done.version).unwrap();
    let check = |id: &RequestId, v: i64| s.check_submit(id, Version(v)).unwrap();
    let c = check(&a.id, a.version.0 + 3);
    assert_eq!((c.ok, c.code), (false, Some(RefusalCode::VersionConflict)));
    let c = check(&done.id, done.version.0 + 1);
    assert_eq!(c.code, Some(RefusalCode::NotDraft));
    let c = check(&RequestId::new("nope"), 1);
    assert_eq!(c.code, Some(RefusalCode::NotFound));
    let c = check(&a.id, a.version.0);
    assert!(c.ok);
    // the dry run changed nothing
    assert_eq!(lane(&s, &a.id), "draft");
    // a batch with a stale version changes nothing either
    let b = good(&s, "b");
    let out = s
        .submit_requests(&[(b.id.clone(), b.version), (a.id.clone(), Version(99))])
        .unwrap();
    assert!(!out.ok);
    assert_eq!(out.results[1].code, Some(RefusalCode::VersionConflict));
    assert_eq!(lane(&s, &b.id), "draft");
}

#[test]
fn single_submit_error_has_the_same_code_and_missing() {
    let (_, s) = parts();
    let d = s.save_draft(draft("t", "", None)).unwrap();
    let chk = s.check_submit(&d.id, d.version).unwrap();
    let err = s.submit_request(&d.id, d.version).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidInput);
    match err {
        CoreError::SubmitRefused(r) => {
            assert_eq!(Some(r.code), chk.code);
            assert_eq!(r.missing, chk.missing);
            assert_eq!(
                r.missing,
                vec!["project".to_string(), "protocol".to_string()]
            );
            assert_eq!(r.message, chk.message);
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn empty_and_repeated_items_are_invalid_input() {
    let (_, s) = parts();
    let a = good(&s, "a");
    assert_eq!(
        s.submit_requests(&[]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    let dup = vec![(a.id.clone(), a.version), (a.id.clone(), a.version)];
    assert_eq!(
        s.submit_requests(&dup).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(lane(&s, &a.id), "draft");
}

#[test]
fn the_store_rolls_back_the_whole_batch_when_one_version_is_stale() {
    let (store, s) = parts();
    let (a, b) = (good(&s, "a"), good(&s, "b"));
    let todo_of = |r: &Request| Request {
        lane: Lane::new(Lane::TODO),
        version: Version(r.version.0 + 1),
        ..r.clone()
    };
    let act = || (ActionKind::Register, None, None);
    let ok = store
        .update_requests_cas_all(&[
            (todo_of(&a), a.version, act()),
            (todo_of(&b), Version(77), act()), // stale
        ])
        .unwrap();
    assert!(!ok);
    for r in [&a, &b] {
        let now = store.get_request(&r.id).unwrap().unwrap();
        assert_eq!((now.lane.0.as_str(), now.version), ("draft", r.version));
        assert!(store.actions(&r.id).unwrap().is_empty());
    }
}

#[test]
fn list_requests_carries_the_version() {
    let (_, s) = parts();
    let a = good(&s, "a");
    let rows = s.list_requests(&ListFilter::default()).unwrap();
    assert_eq!(rows[0].version, a.version);
}
