//! Manual check against a running openspec-mcp (ignored by default):
//!
//! ```text
//! BINONE_LIVE_OPENSPEC_ENDPOINT=http://<host>:<port>/mcp \
//!   cargo test --test live_openspec -- --ignored --nocapture
//! ```
//!
//! - `live_openspec_read_only`: initialize, tool names (`list`, `new`, `status`),
//!   then `list` and `status` are called and read into binone's types.
//!   If `list` is empty, `status` is skipped: the last output line then says
//!   `status は未確認`.
//! - `live_openspec_new`: runs only with `BINONE_LIVE_OPENSPEC_ALLOW_NEW=1`; it
//!   creates one change named `binone-live-test-<unix time>`, checks it shows
//!   up in `list`, then calls `status` on that name and reads the answer into
//!   binone's type. There is no delete tool: the name is printed so it can be
//!   removed by hand.
//!
//! Environment: `BINONE_LIVE_OPENSPEC_ENDPOINT` (required),
//! `BINONE_LIVE_OPENSPEC_STORE` (store id; default `default`),
//! `BINONE_LIVE_OPENSPEC_ALLOW_NEW` (`1` to run the `new` check).
//! Without a real openspec-mcp: `cargo run --example mock_openspec` prints an endpoint.
//!
//! A difference from what binone expects is printed as a sentence that names the
//! tool, the argument and the item, and fails the test.

use binone::openspec::{
    parse_change_list, parse_change_status, OpenSpecRemote, OpenspecError, RemoteConfig,
    ToolOutput, EXPECTED_TOOLS,
};

const STORE_VAR: &str = "BINONE_LIVE_OPENSPEC_STORE";

const ENDPOINT_VAR: &str = "BINONE_LIVE_OPENSPEC_ENDPOINT";
const ALLOW_NEW_VAR: &str = "BINONE_LIVE_OPENSPEC_ALLOW_NEW";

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
    println!("tools binone uses: {}", EXPECTED_TOOLS.join(", "));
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

    let out = must("list", &["--json"], r.list(&["--json"]).await);
    let changes = match parse_change_list(&out.text) {
        Ok(c) => c,
        Err(e) => {
            problems.push(format!("tool `list`, args [\"--json\"]: {e}"));
            vec![]
        }
    };
    let names: Vec<&str> = changes.iter().map(|c| c.name.as_str()).collect();
    println!(
        "list: {} change(s) read as binone changes: [{}]",
        names.len(),
        names.join(", ")
    );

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
        println!("new: NOT RUN ({ALLOW_NEW_VAR}=1 is not set; nothing was created)");
        return;
    }
    let r = remote();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let name = format!("binone-live-test-{stamp}");
    let out = must("new", &[&name], r.new_change(&[&name]).await);
    println!("new `{name}`: created, answer: {}", out.text.trim());
    if !out.stderr.is_empty() {
        println!("new stderr (not read as the answer): {}", out.stderr.trim());
    }

    let out = must("list", &["--json"], r.list(&["--json"]).await);
    let changes = parse_change_list(&out.text)
        .unwrap_or_else(|e| panic!("tool `list`, args [\"--json\"]: {e}"));
    let found = changes.iter().any(|c| c.name == name);
    println!(
        "list after new: {} change(s); `{name}` present: {found}",
        changes.len()
    );
    println!("cleanup: openspec-mcp has no delete tool; remove `{name}` by hand if wanted");
    assert!(
        found,
        "tool `new` answered success for `{name}`, but tool `list` does not show a change with that `name`"
    );

    // status on the change just made, read into binone's type
    let args = ["--change", name.as_str(), "--json"];
    let out = must("status", &args, r.status_of_change(&name).await);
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
    r.shutdown().await;
    assert_eq!(
        s.change_name, name,
        "tool `status` answered a different `changeName`"
    );
}
