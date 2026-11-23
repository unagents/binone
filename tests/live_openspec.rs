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
//!   too; when it does not, one line says that check was NOT RUN.
//! - `live_openspec_new`: runs only with `BINONE_LIVE_OPENSPEC_ALLOW_NEW=1`.
//!   With the newer form (`create`, `change`, `update` offered) it creates one
//!   requirement titled `binone-live-test-<unix time>`, updates its title, and
//!   checks that the requirement list shows it with the new title; the id is
//!   printed. With the 1.0.0 form (`new` offered) it creates one change named
//!   `binone-live-test-<unix time>`, checks it shows up in the list, then calls
//!   `status` on that name. There is no delete tool: the id / name is printed so
//!   it can be removed by hand.
//!
//! Environment: `BINONE_LIVE_OPENSPEC_ENDPOINT` (required),
//! `BINONE_LIVE_OPENSPEC_STORE` (store id; default `default`),
//! `BINONE_LIVE_OPENSPEC_ALLOW_NEW` (`1` to run the `new` check).
//! Without a real openspec-mcp: `cargo run --example mock_openspec` prints an endpoint.
//!
//! A difference from what binone expects is printed as a sentence that names the
//! tool, the argument and the item, and fails the test.

#![allow(deprecated)] // `new_change`: the 1.0.0 form is still checked

use binone::openspec::{
    parse_change_status, ChangeSummary, ListForm, NewRequirement, OpenSpecRemote, OpenspecError,
    RemoteConfig, RequirementUpdate, ToolOutput, EXPECTED_TOOLS,
};

const STORE_VAR: &str = "BINONE_LIVE_OPENSPEC_STORE";

const ENDPOINT_VAR: &str = "BINONE_LIVE_OPENSPEC_ENDPOINT";
const ALLOW_NEW_VAR: &str = "BINONE_LIVE_OPENSPEC_ALLOW_NEW";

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
    if tools.list_form() == Some(ListForm::Artifact) {
        match r.list_requirements(None).await {
            Ok(reqs) => println!(
                "requirement list: {} requirement(s) read: [{}]",
                reqs.len(),
                reqs.iter()
                    .map(|q| format!("{}:{}", q.id, q.status.as_deref().unwrap_or("(no status)")))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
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
    match names.first() {
        None => println!("status: skipped (list returned 0 changes, nothing to ask about)"),
        Some(first) => {
            let args = ["--change", *first, "--json"];
            let out = must("status", &args, r.status_of_change(first).await);
            if !out.stderr.is_empty() {
                println!(
                    "status stderr (not read as the answer): {}",
                    out.stderr.trim()
                );
            }
            match parse_change_status(&out.text) {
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
                Err(e) => problems.push(format!("tool `status`, args {args:?}: {e}")),
            }
        }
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
/// requirement list must show it with the new title.
async fn new_form(r: &OpenSpecRemote, name: &str) {
    let id = r
        .create_requirement(&NewRequirement {
            title: name.to_string(),
            body: "made by binone's live test; safe to delete".into(),
            ..Default::default()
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
    let args = ["--change", name, "--json"];
    let out = must("status", &args, r.status_of_change(name).await);
    let s = parse_change_status(&out.text)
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
