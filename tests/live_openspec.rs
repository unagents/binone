//! Manual check against a running openspec-mcp (ignored by default):
//!
//! ```text
//! BINONE_LIVE_OPENSPEC_ENDPOINT=http://<host>:<port>/mcp \
//!   cargo test --test live_openspec -- --ignored --nocapture
//! ```
//!
//! - `live_openspec_read_only`: initialize, tool names, then the change list
//!   and `status` are called and read into binone's types. If the change list
//!   is empty, `status` is skipped: the last output line then says
//!   `status は未確認`. When the endpoint offers the newer form of `list`
//!   (input `artifact`), the requirement list (read only, no body) is read
//!   too; when it does not, one line says that check was NOT RUN. With
//!   `BINONE_LIVE_OPENSPEC_STATUS_REQUIREMENT=<requirement id>` (with it, `status`
//!   is asked for that requirement; 8.0.0 takes the requirement, not the change) and
//!   `BINONE_LIVE_OPENSPEC_STATUS_CHANGE=<change>` (a change that has a
//!   proposal.md) it also checks that `status` of that change says `done` for
//!   `proposal`; without it, one line says that check was NOT RUN.
//! - `live_openspec_new`: runs only with `BINONE_LIVE_OPENSPEC_ALLOW_NEW=1`.
//!   With the newer form (`create`, `change`, `update` offered) it creates one
//!   requirement titled `binone-live-test-<unix time>`, updates its title, and
//!   checks that the requirement list shows it with the new title; the id is
//!   printed. It then sets its status to `open` and back to `draft`, and
//!   checks after each that the list shows that status and the new title. It then creates the change `binone-live-test-<unix time>` and
//!   its proposal, whose text starts with a frontmatter block (`---` lines
//!   around YAML), and checks that `status` says `done` for `proposal` and that
//!   `show` returns the text as written, the block at its head (openspec-mcp
//!   accepts a frontmatter and gives it back). With the 1.0.0 form (`new` offered) it creates one change named
//!   `binone-live-test-<unix time>`, checks it shows up in the list, then calls
//!   `status` on that name. There is no delete tool: the id / name is printed so
//!   it can be removed by hand.
//!
//! Environment: `BINONE_LIVE_OPENSPEC_ENDPOINT` (required),
//! `BINONE_LIVE_OPENSPEC_STORE` (store id; default `default`),
//! `BINONE_LIVE_OPENSPEC_ALLOW_NEW` (`1` to run the `new` check),
//! `BINONE_LIVE_OPENSPEC_STATUS_CHANGE` (a change with a proposal.md, for the
//! `status` check of the read-only test).
//! Without a real openspec-mcp: `cargo run --example mock_openspec` prints an endpoint.
//!
//! A difference from what binone expects is printed as a sentence that names the
//! tool, the argument and the item, and fails the test.

#![allow(deprecated)] // `new_change`: the 1.0.0 form is still checked

use binone::openspec::{
    ChangeSummary, ListForm, NewArtifact, NewChange, NewRequirement, OpenSpecRemote, OpenspecError,
    RemoteConfig, RequirementUpdate, ToolOutput, EXPECTED_TOOLS,
};

const STORE_VAR: &str = "BINONE_LIVE_OPENSPEC_STORE";

const ENDPOINT_VAR: &str = "BINONE_LIVE_OPENSPEC_ENDPOINT";
const ALLOW_NEW_VAR: &str = "BINONE_LIVE_OPENSPEC_ALLOW_NEW";
/// A change whose `status` must say `done` for the artifact [`CHECKED_ARTIFACT`].
const STATUS_CHANGE_VAR: &str = "BINONE_LIVE_OPENSPEC_STATUS_CHANGE";
const STATUS_REQUIREMENT_VAR: &str = "BINONE_LIVE_OPENSPEC_STATUS_REQUIREMENT";
/// The artifact the `status` and frontmatter checks look at.
const CHECKED_ARTIFACT: &str = "proposal";

/// What `status` says for the artifact `artifact` of `s` (`None`: not in the answer).
fn state_of<'a>(s: &'a binone::openspec::ChangeStatus, artifact: &str) -> Option<&'a str> {
    s.artifacts
        .iter()
        .find(|a| a.id == artifact)
        .map(|a| a.status.as_str())
}

/// The store the live calls use (as `remote` sets it).
fn store_name() -> String {
    match std::env::var(STORE_VAR) {
        Ok(s) if !s.is_empty() => s,
        _ => RemoteConfig::new(String::new()).store,
    }
}

fn remote() -> OpenSpecRemote {
    let endpoint = std::env::var(ENDPOINT_VAR).unwrap_or_else(|_| {
        panic!("環境変数 {ENDPOINT_VAR} が無い (例: {ENDPOINT_VAR}=http://<host>:<port>/mcp)")
    });
    let mut cfg = RemoteConfig::new(endpoint);
    if let Ok(store) = std::env::var(STORE_VAR) {
        if !store.is_empty() {
            cfg.store = store;
        }
    }
    println!("store: {}", cfg.store);
    OpenSpecRemote::new(cfg)
}

fn must(tool: &str, args: &[&str], r: Result<ToolOutput, OpenspecError>) -> ToolOutput {
    r.unwrap_or_else(|e| {
        panic!("tool `{tool}` with args {args:?}: the call failed, binone expected an answer: {e}")
    })
}

/// The change list in whichever form the endpoint has. An answer binone cannot
/// read is a mismatch (returned as a problem); any other failure panics.
async fn changes(r: &OpenSpecRemote, problems: &mut Vec<String>) -> Vec<ChangeSummary> {
    match r.list_changes(None).await {
        Ok(c) => c,
        Err(OpenspecError::BadAnswer { tool, detail }) => {
            problems.push(format!("tool `{tool}` (changes): {detail}"));
            vec![]
        }
        Err(e) => panic!("tool `list` (changes): the call failed, binone expected an answer: {e}"),
    }
}

/// Tool names, checked against what binone calls. Returns the problems found.
async fn check_tools(r: &OpenSpecRemote) -> Vec<String> {
    let check = r
        .check_tools()
        .await
        .unwrap_or_else(|e| panic!("MCP initialize / tools/list failed: {e}"));
    println!("initialize: ok");
    println!(
        "tools offered ({}): {}",
        check.offered.len(),
        check.offered.join(", ")
    );
    println!(
        "tools binone uses: {} and (`new`, or `create` + `change` + `update`)",
        EXPECTED_TOOLS.join(", ")
    );
    if check.is_compatible() {
        println!("tool names: all expected names are offered");
        vec![]
    } else {
        vec![check.describe()]
    }
}

#[tokio::test]
#[ignore]
async fn live_openspec_read_only() {
    let r = remote();
    let mut problems = check_tools(&r).await;

    let changes = changes(&r, &mut problems).await;
    let names: Vec<&str> = changes.iter().map(|c| c.name.as_str()).collect();
    println!(
        "list: {} change(s) read as binone changes: [{}]",
        names.len(),
        names.join(", ")
    );

    // requirement list: only when the endpoint offers the newer form of `list`
    let tools = r.tool_set().await.expect("tool list");
    // (change, requirement id) of a requirement that has a change: `status` (8.0.0) takes the requirement
    let mut with_change: Option<(String, String)> = None;
    if tools.list_form() == Some(ListForm::Artifact) {
        match r.list_requirements(None).await {
            Ok(reqs) => {
                with_change = reqs.iter().find_map(|q| {
                    q.change
                        .clone()
                        .filter(|c| !c.is_empty())
                        .map(|c| (c, q.id.clone()))
                });
                println!(
                    "requirement list: {} requirement(s) read: [{}]",
                    reqs.len(),
                    reqs.iter()
                        .map(|q| format!("{}:{}", q.id, q.state()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Err(OpenspecError::BadAnswer { tool, detail }) => {
                problems.push(format!("tool `{tool}` (requirement): {detail}"))
            }
            Err(e) => panic!("tool `list` (requirement): the call failed: {e}"),
        }
    } else {
        println!(
            "requirement list: NOT RUN (this openspec-mcp does not offer `list` with the input `artifact`; nothing was checked)"
        );
    }

    let mut status_checked = false;
    match &with_change {
        None => println!(
            "status: skipped (no requirement of the store has a change, nothing to ask about)"
        ),
        Some((first, requirement)) => {
            let args = ["--json"];
            match r.status_of_change(&store_name(), requirement).await {
                Ok(s) => {
                    status_checked = true;
                    println!(
                        "status of `{first}`: changeName={} isComplete={:?} artifacts=[{}]",
                        s.change_name,
                        s.is_complete,
                        s.artifacts
                            .iter()
                            .map(|a| format!("{}:{}", a.id, a.status))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
                Err(OpenspecError::BadAnswer { detail, .. }) => {
                    problems.push(format!("tool `status`, args {args:?}: {detail}"))
                }
                Err(e) => panic!(
                    "tool `status` with args {args:?}: the call failed, binone expected an answer: {e}"
                ),
            }
        }
    }

    // `status` of a change known to have a proposal.md: the file is there, so `done`
    match (
        std::env::var(STATUS_CHANGE_VAR),
        std::env::var(STATUS_REQUIREMENT_VAR),
    ) {
        (Ok(change), Ok(requirement)) if !change.is_empty() && !requirement.is_empty() => {
            let s = r
                .status_of_change(&store_name(), &requirement)
                .await
                .unwrap_or_else(|e| {
                    panic!("tool `status` of `{change}` ({STATUS_CHANGE_VAR}): the call failed: {e}")
                });
            match state_of(&s, CHECKED_ARTIFACT) {
                Some("done") => println!(
                    "status check: `{change}` has {CHECKED_ARTIFACT} `done` (its {CHECKED_ARTIFACT}.md is there)"
                ),
                other => problems.push(format!(
                    "tool `status` of `{change}` ({STATUS_CHANGE_VAR}): {CHECKED_ARTIFACT} is {other:?}, binone reads `done` as \"the file is there\""
                )),
            }
        }
        _ => println!(
            "status check of a change with a {CHECKED_ARTIFACT}.md: NOT RUN ({STATUS_CHANGE_VAR} is not set; nothing was checked)"
        ),
    }

    r.shutdown().await;
    for p in &problems {
        println!("MISMATCH: {p}");
    }
    assert!(
        problems.is_empty(),
        "{} mismatch(es) with binone's expectations",
        problems.len()
    );
    // last line: a skipped status must not read like a success
    if !status_checked {
        println!("status は未確認 (list が 0 件のため status を呼んでいない)");
    }
}

#[tokio::test]
#[ignore]
async fn live_openspec_new() {
    if std::env::var(ALLOW_NEW_VAR).as_deref() != Ok("1") {
        // still demand the endpoint, so a missing setting is not hidden by the skip
        let _ = remote();
        println!("create/update/new: NOT RUN ({ALLOW_NEW_VAR}=1 is not set; nothing was created)");
        return;
    }
    let r = remote();
    let check = r
        .check_tools()
        .await
        .unwrap_or_else(|e| panic!("MCP initialize / tools/list failed: {e}"));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let name = format!("binone-live-test-{stamp}");
    if check.has_new_form() {
        new_form(&r, &name).await;
        show_by_id(&r, &name).await;
        written_document(&r, &name).await;
    } else if check.has_legacy_new() {
        legacy_new(&r, &name).await;
    } else {
        println!(
            "create/update/new: NOT RUN (this openspec-mcp offers neither `create` + `change` + `update` nor `new`: {}; nothing was created)",
            check.describe()
        );
    }
    r.shutdown().await;
}

/// The newer form: one requirement is created, its title updated, and the
/// requirement list must show it with the new title. Its status is then set
/// to `open` and back to `draft` (`params` holds only `status`); after each,
/// the list must show that status and the new title.
async fn new_form(r: &OpenSpecRemote, name: &str) {
    let id = r
        .create_requirement(&NewRequirement {
            title: name.to_string(),
            body: "made by binone's live test; safe to delete".into(),
            status: Some("draft".into()), // sent as `steps` (5.0.0 refuses `status`)
        })
        .await
        .unwrap_or_else(|e| panic!("tool `create` (requirement): {e}"));
    println!("create requirement: id {id} (no delete tool: remove it by hand if wanted)");
    let renamed = format!("{name}-renamed");
    let got = r
        .update_requirement(
            &id,
            &RequirementUpdate {
                title: Some(renamed.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_else(|e| panic!("tool `update` (requirement {id}): {e}"));
    println!("update requirement: answered id {got}");
    let listed = r
        .list_requirements(None)
        .await
        .unwrap_or_else(|e| panic!("tool `list` (requirement): {e}"));
    let found = listed.iter().find(|q| q.id == id);
    println!(
        "list after update: {} requirement(s); id {id} present: {}, title: {:?}",
        listed.len(),
        found.is_some(),
        found.and_then(|q| q.title.clone())
    );
    assert_eq!(got, id, "tool `update` answered a different id");
    let found = found.unwrap_or_else(|| {
        panic!("tool `create` answered success for {id}, but `list` (requirement) does not show it")
    });
    assert_eq!(
        found.title.as_deref(),
        Some(renamed.as_str()),
        "tool `update` answered success but `list` shows another title"
    );
    for status in ["open", "draft"] {
        let got = r
            .update_requirement(
                &id,
                &RequirementUpdate {
                    status: Some(status.into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap_or_else(|e| panic!("tool `update` (requirement {id}, status `{status}`): {e}"));
        println!("update requirement status to `{status}`: answered id {got}");
        let listed = r
            .list_requirements(None)
            .await
            .unwrap_or_else(|e| panic!("tool `list` (requirement): {e}"));
        let found = listed.iter().find(|q| q.id == id);
        println!(
            "list after status `{status}`: id {id} present: {}, status: {:?}, title: {:?}",
            found.is_some(),
            found.map(|q| q.state().to_string()),
            found.and_then(|q| q.title.clone())
        );
        assert_eq!(
            got, id,
            "tool `update` (status `{status}`) answered a different id"
        );
        let found = found.unwrap_or_else(|| {
            panic!("tool `update` (status `{status}`) answered success for {id}, but `list` (requirement) does not show it")
        });
        assert_eq!(
            Some(found.state()),
            Some(status),
            "tool `update` answered success for status `{status}` but `list` shows another status"
        );
        assert_eq!(
            found.title.as_deref(),
            Some(renamed.as_str()),
            "tool `update` (status `{status}`) changed the title"
        );
    }
    frontmatter_round_trip(r, name).await;
}

/// Design Risk 1: a requirement whose body starts with a frontmatter block
/// (the four items binone reads and one it does not, `aliases`) is created,
/// read with `show`, updated with one line of the block changed, and read
/// again. Each `show` must give back the body that was sent, byte for byte;
/// otherwise both texts are printed and the test fails.
async fn frontmatter_round_trip(r: &OpenSpecRemote, name: &str) {
    let store = store_name();
    let sent = format!(
        "---\nprotocol: binone/1\nproject: binone\nkind: feature\ntags: [ui, perf]\naliases: [live-check]\n---\n# {name}-frontmatter\n\nMade by binone's live test (frontmatter round trip); safe to delete.\n"
    );
    let id = r
        .create_requirement(&NewRequirement {
            title: format!("{name}-frontmatter"),
            body: sent.clone(),
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("tool `create` (requirement with a frontmatter block): {e}"));
    println!("frontmatter round trip: created requirement id {id}");
    let read_back = |label: &'static str, sent: String, id: String| {
        let store = store.clone();
        async move {
            let docs = r
                .show_requirement_by_id_in(&store, &id)
                .await
                .unwrap_or_else(|e| panic!("tool `show` by id {id} ({label}): {e}"));
            let got = docs
                .iter()
                .find(|d| d.id == id)
                .unwrap_or_else(|| panic!("tool `show` by id {id} ({label}) did not return it"))
                .body
                .clone();
            if got == sent {
                println!("frontmatter round trip ({label}): body matches what was sent, byte for byte (id {id})");
            } else {
                println!("frontmatter round trip ({label}): body differs (id {id})");
                println!("--- sent ---\n{sent:?}\n--- returned ---\n{got:?}");
                panic!("tool `show` ({label}) returned another body than the one sent");
            }
        }
    };
    read_back("after create", sent.clone(), id.clone()).await;
    let changed = sent.replace("kind: feature\n", "kind: bug\n");
    assert_ne!(changed, sent);
    let got = r
        .update_requirement(
            &id,
            &RequirementUpdate {
                body: Some(changed.clone()),
                ..Default::default()
            },
        )
        .await
        .unwrap_or_else(|e| {
            panic!("tool `update` (requirement {id}, body with a changed frontmatter line): {e}")
        });
    assert_eq!(got, id, "tool `update` answered a different id");
    read_back("after update", changed, id.clone()).await;
}

/// A requirement made with no change is read back with `show` by its `id`
/// (openspec-mcp 2.1.0). A peer whose `show` does not take `id` is skipped, and
/// the output says so. The body comes back as `show` has it (the real one adds
/// a newline at its end), so only the text is compared.
async fn show_by_id(r: &OpenSpecRemote, name: &str) {
    match r.show_takes_id().await {
        Ok(true) => {}
        Ok(false) => {
            println!("show by id: SKIPPED (this openspec-mcp's `show` takes no `id`)");
            return;
        }
        Err(e) => {
            println!("show by id: SKIPPED (the tools could not be read: {e})");
            return;
        }
    }
    let body = "made by binone's live test (show by id); safe to delete";
    let id = r
        .create_requirement(&NewRequirement {
            title: format!("{name}-by-id"),
            body: body.into(),
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("tool `create` (requirement, no change): {e}"));
    let docs = r
        .show_requirement_by_id_in(&store_name(), &id)
        .await
        .unwrap_or_else(|e| panic!("tool `show` by id {id} (no change): {e}"));
    let d = docs
        .iter()
        .find(|d| d.id == id)
        .unwrap_or_else(|| panic!("tool `show` by id {id} did not return it"));
    println!("show by id: id {id} read, body {:?}", d.body);
    assert_eq!(d.body.trim_end_matches('\n'), body);
}

/// A change `name` and its proposal are created; the proposal's text starts
/// with a frontmatter block. `status` must then say `done` for `proposal`, and
/// `show` must return the text as written, the block at its head.
async fn written_document(r: &OpenSpecRemote, name: &str) {
    let store = store_name();
    // 7.0.0: the requirement comes first; the `change` tool links it
    let requirement = r
        .create_requirement(&NewRequirement {
            title: name.to_string(),
            body: "made by binone's live test (written document); safe to delete".into(),
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("tool `create` (requirement of change {name}): {e}"));
    let made = r
        .create_change(&NewChange {
            name: name.to_string(),
            description: Some("made by binone's live test; safe to delete".into()),
            requirement: Some(requirement.clone()),
            ..Default::default()
        })
        .await
        .unwrap_or_else(|e| panic!("tool `change` (name {name}): {e}"));
    println!("create change: `{made}` (requirement {requirement}; delete both by hand if wanted)");
    let text = format!(
        "---\nlive_check: binone\nmade_for: frontmatter\n---\n# {name}\n\nMade by binone's live test; safe to delete.\n"
    );
    let id = r
        .create_artifact(&NewArtifact {
            artifact: CHECKED_ARTIFACT.into(),
            change: name.to_string(),
            requirement: requirement.clone(),
            body: text.clone(),
            capability: None,
        })
        .await
        .unwrap_or_else(|e| {
            panic!("tool `create` ({CHECKED_ARTIFACT} of `{name}`, text with a frontmatter block): {e}")
        });
    println!(
        "create {CHECKED_ARTIFACT} of `{name}`: id {id}, its text starts with a frontmatter block"
    );

    let s = r
        .status_of_change(&store, &requirement)
        .await
        .unwrap_or_else(|e| panic!("tool `status` of `{name}`: {e}"));
    let state = state_of(&s, CHECKED_ARTIFACT);
    assert_eq!(
        state,
        Some("done"),
        "tool `status` of `{name}` after its {CHECKED_ARTIFACT} was written: binone reads `done` as \"the file is there\""
    );
    println!("status check: `{name}` has {CHECKED_ARTIFACT} `done` after it was written");

    let doc = r
        .show_document_in(&store, name, CHECKED_ARTIFACT)
        .await
        .unwrap_or_else(|e| panic!("tool `show` ({CHECKED_ARTIFACT} of `{name}`): {e}"));
    assert!(
        doc.body.starts_with("---\n"),
        "tool `show` ({CHECKED_ARTIFACT} of `{name}`) did not return the frontmatter block at its head: {:?}",
        doc.body
    );
    assert_eq!(
        doc.body, text,
        "tool `show` ({CHECKED_ARTIFACT} of `{name}`) returned another text than the one written"
    );
    println!(
        "frontmatter check: ok (`create` accepted a {CHECKED_ARTIFACT} with a frontmatter block, `show` returned it unchanged, the block at its head)"
    );
}

/// The 1.0.0 form: a change is made with `new`, and shows up in the list and in `status`.
async fn legacy_new(r: &OpenSpecRemote, name: &str) {
    let out = must("new", &[name], r.new_change(&[name]).await);
    println!("new `{name}`: created, answer: {}", out.text.trim());
    if !out.stderr.is_empty() {
        println!("new stderr (not read as the answer): {}", out.stderr.trim());
    }

    let mut problems = Vec::new();
    let listed = changes(r, &mut problems).await;
    assert!(problems.is_empty(), "{problems:?}");
    let found = listed.iter().any(|c| c.name == name);
    println!(
        "list after new: {} change(s); `{name}` present: {found}",
        listed.len()
    );
    println!("cleanup: openspec-mcp has no delete tool; remove `{name}` by hand if wanted");
    assert!(
        found,
        "tool `new` answered success for `{name}`, but tool `list` does not show a change with that `name`"
    );

    // status on the change just made, read into binone's type
    // (the 1.0.0 form takes the change's name; it has no requirements)
    let args = ["--change", name, "--json"];
    let s = r
        .status_of_change(&store_name(), name)
        .await
        .unwrap_or_else(|e| panic!("tool `status`, args {args:?}: {e}"));
    println!(
        "status of `{name}`: changeName={} isComplete={:?} artifacts=[{}]",
        s.change_name,
        s.is_complete,
        s.artifacts
            .iter()
            .map(|a| format!("{}:{}", a.id, a.status))
            .collect::<Vec<_>>()
            .join(", ")
    );
    assert_eq!(
        s.change_name, name,
        "tool `status` answered a different `changeName`"
    );
}
