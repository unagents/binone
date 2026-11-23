//! A small MCP server shaped like the real openspec-mcp 1.0.0 as measured:
//! tools `list`, `new`, `status`; input `{store, args}`; the answer is the CLI's
//! stdout as one text content, then (when the CLI printed anything on stderr)
//! a second text content that starts with `stderr:\n`; a CLI failure is
//! `isError: true`. Shared by `tests/openspec_remote.rs` and
//! `examples/mock_openspec.rs`.
#![allow(dead_code)] // each user takes a part

use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{schemars, tool, tool_handler, tool_router, ServerHandler};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Input of each tool.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CallArgs {
    /// Store id (required, not empty).
    #[schemars(length(min = 1))]
    pub store: String,
    /// CLI arguments after the command, one item per argument.
    pub args: Option<Vec<String>>,
}

/// The CLI's failure text for a positional argument `status` does not take.
pub const STATUS_TOO_MANY: &str =
    "stderr:\nerror: too many arguments for 'status'. Expected 0 arguments but got 1.\n";

fn ok(stdout: String, stderr: &str) -> CallToolResult {
    let mut c = vec![ContentBlock::text(stdout)];
    if !stderr.is_empty() {
        c.push(ContentBlock::text(format!("stderr:\n{stderr}")));
    }
    CallToolResult::success(c)
}

fn failed(text: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(text)])
}

/// Requests the mock has received (`tool:first-arg`; for `status` the change
/// name after `--change`), with a signal for each new one.
#[derive(Clone, Default)]
pub struct Received(Arc<(Mutex<Vec<String>>, tokio::sync::Notify)>);

impl Received {
    fn push(&self, tool: &str, first: Option<&str>) {
        let tag = format!("{tool}:{}", first.unwrap_or_default());
        self.0 .0.lock().unwrap().push(tag);
        self.0 .1.notify_waiters();
    }

    pub fn has(&self, tag: &str) -> bool {
        self.0 .0.lock().unwrap().iter().any(|t| t == tag)
    }

    /// Returns once the mock has received `tag` (bounded; panics if it never does).
    pub async fn wait_for(&self, tag: &str) {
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
pub struct Mock {
    pub changes: Arc<Mutex<Vec<String>>>,
    pub received: Received,
    pub tool_router: ToolRouter<Self>,
}

impl Mock {
    pub fn with_state(changes: Arc<Mutex<Vec<String>>>, received: Received) -> Self {
        Mock {
            changes,
            received,
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_router]
impl Mock {
    /// With `--json`: `{"changes":[{"name":..}],"root":{..}}` on stdout only.
    /// Without: a plain text list.
    #[tool(description = "list changes")]
    async fn list(&self, Parameters(a): Parameters<CallArgs>) -> CallToolResult {
        let args = a.args.unwrap_or_default();
        self.received.push("list", args.first().map(String::as_str));
        if args.first().map(String::as_str) == Some("hang") {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let names = self.changes.lock().unwrap().clone();
        if args.iter().any(|x| x == "--json") {
            let changes: Vec<_> = names
                .iter()
                .map(|n| serde_json::json!({"name": n, "status": "no-tasks"}))
                .collect();
            let v = serde_json::json!({
                "changes": changes,
                "root": {"path": "/mock/openspec", "source": "default"}
            });
            ok(v.to_string(), "")
        } else {
            ok(format!("store={} changes={}", a.store, names.join(",")), "")
        }
    }

    /// `[<name>, "--description", "..."]`; the CLI prints a progress line on stderr.
    #[allow(clippy::wrong_self_convention, clippy::new_ret_no_self)] // the tool is named `new`
    #[tool(description = "new change")]
    async fn new(&self, Parameters(a): Parameters<CallArgs>) -> CallToolResult {
        let first = a.args.unwrap_or_default().into_iter().next();
        self.received.push("new", first.as_deref());
        let Some(name) = first else {
            return failed("stderr:\nerror: missing required argument 'name'\n".into());
        };
        if name == "hang" {
            // request received, never answered
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let mut c = self.changes.lock().unwrap();
        if c.contains(&name) {
            return failed(format!("stderr:\nChange '{name}' already exists\n"));
        }
        c.push(name.clone());
        ok(
            format!("Created change '{name}'"),
            &format!("- Creating change '{name}'...\n"),
        )
    }

    /// Takes `--change <name>` and `--json` only. A positional argument fails
    /// as the CLI does. A success carries a progress line on stderr.
    #[tool(description = "status")]
    async fn status(&self, Parameters(a): Parameters<CallArgs>) -> CallToolResult {
        let args = a.args.unwrap_or_default();
        let mut change = None;
        let mut json = false;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--json" => json = true,
                "--change" => {
                    i += 1;
                    change = args.get(i).cloned();
                }
                x if x.starts_with('-') => {
                    return failed(format!("stderr:\nerror: unknown option '{x}'\n"))
                }
                _ => return failed(STATUS_TOO_MANY.to_string()),
            }
            i += 1;
        }
        self.received.push("status", change.as_deref());
        let Some(name) = change else {
            return failed("stderr:\nerror: Missing required option --change\n".into());
        };
        if name == "hang" {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        if !self.changes.lock().unwrap().contains(&name) {
            return failed(format!("stderr:\nError: Change '{name}' not found\n"));
        }
        let progress = "- Loading change status...\n";
        if json {
            let v = serde_json::json!({
                "changeName": name,
                "schemaName": "spec-driven",
                "isComplete": false,
                "applyRequires": ["tasks"],
                "artifacts": [
                    {"id": "proposal", "outputPath": "proposal.md", "status": "ready"},
                    {"id": "design", "outputPath": "design.md", "status": "blocked"}
                ]
            });
            ok(v.to_string(), progress)
        } else {
            ok(format!("Change: {name}"), progress)
        }
    }
}

#[tool_handler]
impl ServerHandler for Mock {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}
