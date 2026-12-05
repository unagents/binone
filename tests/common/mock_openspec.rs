//! Two small MCP servers shaped like openspec-mcp.
//!
//! [`Mock`] is the 1.0.0 form as measured:
//! tools `list`, `new`, `status`; input `{store, args}`; the answer is the CLI's
//! stdout as one text content, then (when the CLI printed anything on stderr)
//! a second text content that starts with `stderr:\n`; a CLI failure is
//! `isError: true`.
//!
//! [`MockV2`] is the newer form: `list` (input `store`, `artifact`, `filter`),
//! `create`, `change`, `update`, `status`; no `new`. Its inputs are checked as
//! the tool specification says and every failure is `isError: true`; results
//! are one JSON text (`list`), or `{"id":"<UUID>"}` (`create`, `update`) /
//! `{"change":"<name>"}` (`change`), as openspec-mcp 2.0.0 answers. As in
//! 2.0.0: an `update` that changes nothing, or sets `status`, `title` or
//! `change` to an empty text, fails; `show` of a change with no requirement
//! fails; a created body comes back with a newline at its end; a `list` can
//! fail as a call (not as `isError`) when [`StateV2::list_call_fails`] is set;
//! `status` says `done` for an artifact whose document the called store has
//! (the file is there) and `ready` otherwise. A test can make `status` fail in
//! four ways: [`StateV2::status_refused`], [`StateV2::status_unreadable`],
//! [`StateV2::status_omit`], [`StateV2::hide_status`].
//!
//! Shared by `tests/openspec_remote.rs` and `examples/mock_openspec.rs`.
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
    /// Only `status` of 8.0.0 takes it; the older forms ignore it. The legacy
    /// mocks (no requirements) read it as the change's name.
    pub requirement: Option<String>,
}

/// Input of `status` (openspec-mcp 8.0.0): `store` and `requirement` are
/// required (a missing one is refused as an argument error, -32602, before
/// the tool runs); `args` is optional.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct StatusArgs {
    #[schemars(length(min = 1))]
    pub store: String,
    /// The requirement (UUID) whose change is read.
    pub requirement: String,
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

    /// Has the mock received any call of `tool` (whatever its first item)?
    pub fn any(&self, tool: &str) -> bool {
        let prefix = format!("{tool}:");
        self.0
             .0
            .lock()
            .unwrap()
            .iter()
            .any(|t| t.starts_with(&prefix))
    }

    /// Every tag of `tool` received so far, in order (`tool:first`).
    pub fn tags(&self, tool: &str) -> Vec<String> {
        let prefix = format!("{tool}:");
        self.0
             .0
            .lock()
            .unwrap()
            .iter()
            .filter(|t| t.starts_with(&prefix))
            .cloned()
            .collect()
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
        let names = self.changes.lock().unwrap().clone();
        let mut args = a.args.unwrap_or_default();
        if let Some(r) = a.requirement {
            args.insert(0, r);
            args.insert(0, "--change".into());
        }
        status_result(&names, &[], &[], &[], &self.received, args).await
    }
}

/// `status` as the CLI does it, for the changes `names`. `written` holds the
/// `(change, artifact)` of every document the called store has: an artifact
/// with a document is `done` (only `proposal` is told so here; the mocks
/// without documents pass none, so it stays `ready`). An artifact named in
/// `omit` is left out of the JSON answer. `words` holds `(artifact, word)`:
/// that artifact is given that word instead of its own.
async fn status_result(
    names: &[String],
    written: &[(String, String)],
    omit: &[String],
    words: &[(String, String)],
    received: &Received,
    args: Vec<String>,
) -> CallToolResult {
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
    received.push("status", change.as_deref());
    let Some(name) = change else {
        return failed("stderr:\nerror: Missing required option --change\n".into());
    };
    if name == "hang" {
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
    if !names.contains(&name) {
        return failed(format!("stderr:\nError: Change '{name}' not found\n"));
    }
    let progress = "- Loading change status...\n";
    if json {
        let has = |artifact: &str| written.iter().any(|(c, a)| *c == name && a == artifact);
        let first = if has("proposal") { "done" } else { "ready" };
        let mut v = serde_json::json!({
            "changeName": name,
            "schemaName": "spec-driven",
            "isComplete": false,
            "applyRequires": ["tasks"],
            "artifacts": [
                {"id": "proposal", "outputPath": "proposal.md", "status": first},
                {"id": "design", "outputPath": "design.md", "status": "blocked"}
            ]
        });
        if let Some(items) = v["artifacts"].as_array_mut() {
            items.retain(|i| !omit.iter().any(|o| i["id"] == o.as_str()));
            for i in items.iter_mut() {
                if let Some((_, w)) = words.iter().find(|(a, _)| i["id"] == a.as_str()) {
                    i["status"] = w.as_str().into();
                }
            }
        }
        ok(v.to_string(), progress)
    } else {
        ok(format!("Change: {name}"), progress)
    }
}

#[tool_handler]
impl ServerHandler for Mock {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

// ---------------------------------------------------------------- newer form

/// Input of `list` (newer form). Every item is optional in the schema so that a
/// missing or wrong item is answered as `isError: true`, as the specification says.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ListArgsV2 {
    pub store: Option<String>,
    /// `changes` (default) or `requirement`.
    pub artifact: Option<String>,
    /// `{ "key": string, "value": string }`.
    pub filter: Option<serde_json::Value>,
}

/// Input of `create` (openspec-mcp 4.x): the items of a requirement and of a
/// schema artifact go in `params`; a schema artifact names its `schema`.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CreateArgs {
    pub store: Option<String>,
    pub artifact: Option<String>,
    /// The schema (top level). Required for a schema artifact; a requirement
    /// belongs to no schema: giving it for a requirement is an error.
    pub schema: Option<String>,
    /// 7.0.0: the id of the requirement of the change (a schema artifact).
    pub requirement: Option<String>,
    /// The items: a requirement's (`title`, `body`, `steps`, `tags`), or a
    /// schema artifact's (`change`, `body`, and `capability` for `specs`).
    pub params: Option<serde_json::Value>,
    /// Not an input of 4.x: a `body` on the top level is refused.
    #[schemars(skip)]
    pub body: Option<serde_json::Value>,
}

impl CreateArgs {
    /// The top-level items this input carried.
    fn given(&self) -> Vec<String> {
        [
            ("store", self.store.is_some()),
            ("artifact", self.artifact.is_some()),
            ("schema", self.schema.is_some()),
            ("requirement", self.requirement.is_some()),
            ("params", self.params.is_some()),
        ]
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(k, _)| k.to_string())
        .collect()
    }
}

/// What `params` of a requirement can carry.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequirementParams {
    pub title: Option<String>,
    pub body: Option<String>,
    /// openspec-mcp 5.0.0: the state is `steps`; `status` is refused (see
    /// [`STATUS_NOT_A_FIELD`]).
    pub steps: Option<String>,
    /// openspec-mcp 7.0.0: written in `params`, kept as the tags.
    pub tags: Option<Vec<String>>,
}

/// What openspec-mcp 5.0.0 says to `status` in the params of a requirement.
pub const STATUS_NOT_A_FIELD: &str =
    "params.status is not a field of requirement (it has title, body, steps, tags)";

/// What openspec-mcp 7.0.0 says to `change` in the params of a requirement
/// (`artifacts` is refused the same way): a change is linked by the `change` tool.
pub fn not_a_field(item: &str) -> String {
    format!("params.{item} is not a field of requirement (it has title, body, steps, tags)")
}

/// What openspec-mcp says when `schema` is given for a requirement.
const NO_SCHEMA: &str = "A requirement belongs to no schema: giving `schema` for it is an error.";

/// One `create` of a requirement the mock took in: its top-level items and `params`.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateCall {
    pub inputs: Vec<String>,
    pub params: serde_json::Value,
}

fn requirement_params(v: &Option<serde_json::Value>) -> Result<RequirementParams, CallToolResult> {
    let Some(v) = v else {
        return Err(failed("params is required for a requirement".into()));
    };
    if !v.is_object() {
        return Err(failed("params must be an object".into()));
    }
    if v.get("status").is_some() {
        return Err(failed(STATUS_NOT_A_FIELD.into()));
    }
    for item in ["change", "artifacts"] {
        if v.get(item).is_some() {
            return Err(failed(not_a_field(item)));
        }
    }
    serde_json::from_value(v.clone()).map_err(|e| failed(format!("params: {e}")))
}

/// What `params` of a schema artifact can carry.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactParams {
    pub change: Option<String>,
    pub body: Option<String>,
    pub capability: Option<String>,
}

/// Input of `show`.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ShowArgs {
    pub store: Option<String>,
    pub change: Option<String>,
    /// `requirement`, `proposal` or `specs`.
    pub artifact: Option<String>,
    pub capability: Option<String>,
}

/// Input of `show` in 2.1.0: `id` is added and `change` is no longer required.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ShowArgsV21 {
    /// Required (with `artifact`) in 2.1.0.
    pub store: String,
    /// The UUID of the document (what `list` returns as `id`).
    pub id: Option<String>,
    pub change: Option<String>,
    /// `requirement`, `proposal` or `specs`.
    pub artifact: String,
    pub capability: Option<String>,
}

/// What both forms of `show` are handled as.
pub struct ShowIn {
    pub store: Option<String>,
    pub id: Option<String>,
    pub change: Option<String>,
    pub artifact: Option<String>,
    pub capability: Option<String>,
}

/// Input of `change`.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct ChangeArgs {
    pub store: Option<String>,
    /// Required (openspec-mcp 4.x): only `"new"` is modelled here.
    pub operation: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub goal: Option<String>,
    /// 7.0.0: the id of the requirement that gets the change (or `goal`).
    pub requirement: Option<String>,
    pub schema: Option<String>,
}

/// Input of `update`.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct UpdateArgs {
    pub store: Option<String>,
    pub artifact: Option<String>,
    pub id: Option<String>,
    /// The schema (top level). A requirement belongs to no schema: giving it
    /// for a requirement is an error.
    pub schema: Option<String>,
    /// The items to change (`status`, `change`, `title`, `body`).
    pub params: Option<serde_json::Value>,
}

impl UpdateArgs {
    /// The top-level items this input carried.
    fn given(&self) -> Vec<String> {
        [
            ("store", self.store.is_some()),
            ("artifact", self.artifact.is_some()),
            ("id", self.id.is_some()),
            ("schema", self.schema.is_some()),
            ("params", self.params.is_some()),
        ]
        .into_iter()
        .filter(|(_, on)| *on)
        .map(|(k, _)| k.to_string())
        .collect()
    }
}

#[derive(Debug, Clone)]
pub struct Requirement {
    pub id: String,
    pub store: String,
    pub title: String,
    /// The state (`steps` in 5.0.0).
    pub status: String,
    /// The requirement was written before 5.0.0: list and show give it as
    /// `status` and give no `steps`.
    pub legacy: bool,
    pub change: Option<String>,
    pub body: String,
    pub updated_at: i64,
}

/// A `proposal` or `specs` document the newer mock keeps.
#[derive(Debug, Clone)]
pub struct Doc {
    pub id: String,
    pub store: String,
    pub artifact: String,
    pub change: String,
    pub capability: Option<String>,
    pub body: String,
    pub updated_at: i64,
}

/// What the newer mock keeps.
#[derive(Debug, Default)]
pub struct StateV2 {
    /// The documents of the schema artifacts created (what `show` returns).
    pub docs: Vec<Doc>,
    /// Do not offer `show` (an openspec-mcp from before `show`). Read when the
    /// mock is made.
    pub hide_show: bool,
    /// Ids of requirements `show` leaves out of its answer.
    pub show_omit: Vec<String>,
    /// Do not offer `status`. Read when the mock is made.
    pub hide_status: bool,
    /// `status` is received and refused (`isError`, text [`STATUS_REFUSED`]).
    pub status_refused: bool,
    /// `status` is received and answers text that is not its JSON
    /// ([`STATUS_UNREADABLE`]).
    pub status_unreadable: bool,
    /// Ids of artifacts `status` leaves out of its answer.
    pub status_omit: Vec<String>,
    /// `(artifact, word)`: `status` gives that artifact that word (one it
    /// does not otherwise use, for instance) instead of its own.
    pub status_words: Vec<(String, String)>,
    /// The `store` of every `status` received, in order.
    pub status_stores: Vec<String>,
    /// The `requirement` of every `status` received, in order.
    pub status_requirements: Vec<String>,
    /// `(store, artifact)` of every `show` by change received, in order.
    pub shows: Vec<(String, String)>,
    /// `show` is received and never answered.
    pub show_hang: bool,
    /// `show` of a document by change answers without the item `body`.
    pub show_without_body: bool,
    /// Be 2.1.0: `show` takes `id` (required: `store`, `artifact`) and the
    /// server says version "2.1.0". Read when a session is made; false = 2.0.0.
    pub show_by_id: bool,
    /// `list` fails as a call (a protocol error, not `isError`), as when openspec-mcp
    /// hits a database exception.
    pub list_call_fails: bool,
    /// (name, schema)
    pub changes: Vec<(String, String)>,
    pub requirements: Vec<Requirement>,
    /// (artifact, change, capability) of every schema artifact created
    pub artifacts: Vec<(String, String, Option<String>)>,
    /// `(id, status)`: an `update` of that requirement with that `status` is
    /// received and never answered.
    pub hang_status: Vec<(String, String)>,
    /// `(id, status)`: an `update` of that requirement with that `status` fails.
    pub fail_status: Vec<(String, String)>,
    /// Every `update` that passed the input checks, in order.
    pub updates: Vec<UpdateCall>,
    /// Every `create` of a requirement that passed the input checks.
    pub creates: Vec<(String, String)>,
    /// The input of every `create` of a requirement that passed the input checks.
    pub create_calls: Vec<CreateCall>,
    /// Called (outside the state lock) after each `update` that passed the input checks.
    pub on_update: UpdateHook,
    /// Stores whose `list` of requirements is refused (`isError`).
    pub list_refused_stores: Vec<String>,
    clock: i64,
}

impl StateV2 {
    /// Puts a requirement in `store` as if made outside binone; returns its
    /// update time (ms).
    pub fn put_requirement(
        &mut self,
        store: &str,
        id: &str,
        title: &str,
        status: &str,
        change: Option<&str>,
        body: &str,
    ) -> i64 {
        self.clock += 1;
        let at = 1_700_000_000_000 + self.clock;
        self.requirements.retain(|r| r.id != id || r.store != store);
        self.requirements.push(Requirement {
            id: id.into(),
            store: store.into(),
            title: title.into(),
            status: status.into(),
            legacy: false,
            change: change.map(str::to_string),
            body: body.into(),
            updated_at: at,
        });
        at
    }

    /// Writes the managed items (project, kind, tags) of `id` into the head of
    /// its body, as binone's write side does; the update time moves on.
    pub fn manage_requirement(&mut self, id: &str, project: &str, kind: &str, tags: &[&str]) {
        let body = self
            .requirements
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.body.clone())
            .unwrap();
        let update = binone::frontmatter::ManagedUpdate {
            project: Some(project.into()),
            kind: Some(kind.into()),
            tags: Some(tags.iter().map(|t| t.to_string()).collect()),
            ..Default::default()
        };
        let body = binone::frontmatter::write_managed(&body, &update);
        self.rewrite_requirement_body(id, &body);
    }

    /// Removes the requirement `id` from every store, as if deleted outside binone.
    pub fn remove_requirement(&mut self, id: &str) {
        self.requirements.retain(|r| r.id != id);
    }

    /// Rewrites the body of `id` (every store) as if changed outside binone and
    /// moves its update time on; returns the new update time.
    pub fn rewrite_requirement_body(&mut self, id: &str, body: &str) -> i64 {
        self.clock += 1;
        let at = 1_700_000_000_000 + self.clock;
        for r in self.requirements.iter_mut().filter(|r| r.id == id) {
            r.body = body.into();
            r.updated_at = at;
        }
        at
    }
}

/// The callback of [`UpdateHook`].
pub type UpdateFn = Arc<dyn Fn(&UpdateCall) + Send + Sync>;

/// A callback run when an `update` is received.
#[derive(Clone, Default)]
pub struct UpdateHook(pub Option<UpdateFn>);

impl std::fmt::Debug for UpdateHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "UpdateHook(set)"
        } else {
            "UpdateHook(none)"
        })
    }
}

/// The items of an `update` of a requirement once `params` is read.
struct UpdateIn {
    store: Option<String>,
    status: Option<String>,
    change: Option<String>,
    title: Option<String>,
    body: Option<String>,
}

/// One `update` the mock took in: the items it carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateCall {
    pub store: String,
    pub id: String,
    /// The top-level items of the input.
    pub inputs: Vec<String>,
    /// The names of the items in `params`, in the order sent.
    pub params: Vec<String>,
    pub status: Option<String>,
    pub change: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
}

/// What `status` says when [`StateV2::status_refused`] is set.
pub const STATUS_REFUSED: &str = "status refused";
/// What `status` answers when [`StateV2::status_unreadable`] is set.
pub const STATUS_UNREADABLE: &str = "this is not the JSON of a status";

/// The artifacts of the schema every change gets in this mock.
pub const MOCK_SCHEMA_ARTIFACTS: [&str; 4] = ["proposal", "specs", "design", "tasks"];

fn id_text(id: &str) -> CallToolResult {
    ok(serde_json::json!({ "id": id }).to_string(), "")
}

fn change_text(name: &str) -> CallToolResult {
    ok(serde_json::json!({ "change": name }).to_string(), "")
}

/// The body as 2.0.0 keeps it: with a newline at its end.
fn with_newline(body: String) -> String {
    if body.ends_with('\n') {
        body
    } else {
        body + "\n"
    }
}

fn need<'a>(v: &'a Option<String>, what: &str) -> Result<&'a str, CallToolResult> {
    match v.as_deref() {
        Some(s) if !s.is_empty() => Ok(s),
        _ => Err(failed(format!("{what} is required"))),
    }
}

/// `String(value)` of a JSON value, as the real list compares.
fn as_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn check_filter(f: &Option<serde_json::Value>) -> Result<Option<(String, String)>, CallToolResult> {
    let Some(f) = f else { return Ok(None) };
    let bad = || failed("filter must be {\"key\": string, \"value\": string}".into());
    let o = f.as_object().ok_or_else(bad)?;
    if o.len() != 2 {
        return Err(bad());
    }
    match (
        o.get("key").and_then(|v| v.as_str()),
        o.get("value").and_then(|v| v.as_str()),
    ) {
        (Some(k), Some(v)) => Ok(Some((k.to_string(), v.to_string()))),
        _ => Err(bad()),
    }
}

fn keep(
    items: Vec<serde_json::Value>,
    filter: &Option<(String, String)>,
) -> Vec<serde_json::Value> {
    match filter {
        None => items,
        Some((k, v)) => items
            .into_iter()
            .filter(|i| i.get(k).is_some_and(|x| &as_text(x) == v))
            .collect(),
    }
}

#[derive(Clone)]
pub struct MockV2 {
    pub state: Arc<Mutex<StateV2>>,
    pub received: Received,
    pub tool_router: ToolRouter<Self>,
}

impl MockV2 {
    pub fn with_state(state: Arc<Mutex<StateV2>>, received: Received) -> Self {
        let mut tool_router = Self::tool_router();
        let hide_show = state.lock().unwrap().hide_show;
        if state.lock().unwrap().hide_status {
            tool_router.remove_route("status");
        }
        if hide_show {
            tool_router.remove_route("show");
        } else if state.lock().unwrap().show_by_id {
            tool_router.remove_route("show");
            tool_router += Self::tool_router_v21();
        }
        MockV2 {
            state,
            received,
            tool_router,
        }
    }
}

impl MockV2 {
    fn list_inner(&self, a: ListArgsV2) -> CallToolResult {
        if let Err(e) = need(&a.store, "store") {
            return e;
        }
        let artifact = a.artifact.as_deref().unwrap_or("changes");
        if artifact != "changes" && artifact != "requirement" {
            return failed(format!(
                "artifact must be one of changes, requirement: {artifact:?}"
            ));
        }
        let filter = match check_filter(&a.filter) {
            Ok(f) => f,
            Err(e) => return e,
        };
        let store = a.store.clone().unwrap_or_default();
        let st = self.state.lock().unwrap();
        if artifact == "requirement" && st.list_refused_stores.contains(&store) {
            return failed(format!("store {store:?} cannot be read"));
        }
        if artifact == "changes" {
            let items = st
                .changes
                .iter()
                .map(|(n, s)| {
                    serde_json::json!({
                        "name": n,
                        "completedTasks": 0,
                        "totalTasks": 0,
                        "lastModified": "2026-01-01T00:00:00.000Z",
                        "status": "no-tasks",
                        "schema": s
                    })
                })
                .collect();
            let v = serde_json::json!({
                "changes": keep(items, &filter),
                "root": {"path": "/mock/openspec", "source": "default"}
            });
            return ok(v.to_string(), "");
        }
        let items = st
            .requirements
            .iter()
            .filter(|r| r.store == store)
            .map(|r| {
                let mut o = serde_json::json!({
                    "id": r.id, "store": [r.store], "title": r.title, r.state_key(): r.status, "updatedAt": r.updated_at
                });
                if let Some(c) = &r.change {
                    o["change"] = c.clone().into();
                }
                o
            })
            .collect();
        ok(
            serde_json::json!({ "requirements": keep(items, &filter) }).to_string(),
            "",
        )
    }
}

#[tool_router]
impl MockV2 {
    #[tool(description = "list changes or requirements")]
    async fn list(
        &self,
        Parameters(a): Parameters<ListArgsV2>,
    ) -> Result<CallToolResult, rmcp::ErrorData> {
        self.received.push("list", a.artifact.as_deref());
        if self.state.lock().unwrap().list_call_fails {
            return Err(rmcp::ErrorData::internal_error(
                "SqliteError: database is locked",
                None,
            ));
        }
        Ok(self.list_inner(a))
    }

    #[tool(description = "create a requirement or a schema artifact")]
    async fn create(&self, Parameters(a): Parameters<CreateArgs>) -> CallToolResult {
        self.received.push("create", a.artifact.as_deref());
        if let Err(e) = need(&a.store, "store") {
            return e;
        }
        let artifact = match need(&a.artifact, "artifact") {
            Ok(x) => x.to_string(),
            Err(e) => return e,
        };
        if a.body.is_some() {
            return failed("the items go in params".into());
        }
        if artifact == "requirement" {
            if a.schema.is_some() {
                return failed(NO_SCHEMA.into());
            }
            let p = match requirement_params(&a.params) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let title = match need(&p.title, "params.title") {
                Ok(t) => t.to_string(),
                Err(e) => return e,
            };
            let Some(body) = p.body.clone() else {
                return failed("params.body is required".into());
            };
            if title == "hang" {
                // request received, never answered
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
            let mut st = self.state.lock().unwrap();
            st.clock += 1;
            st.creates
                .push((a.store.clone().unwrap_or_default(), title.clone()));
            st.create_calls.push(CreateCall {
                inputs: a.given(),
                params: a.params.clone().unwrap_or_default(),
            });
            let r = Requirement {
                id: uuid::Uuid::new_v4().to_string(),
                store: a.store.clone().unwrap_or_default(),
                title,
                status: p.steps.clone().unwrap_or_else(|| "draft".into()),
                legacy: false,
                change: None,
                body: with_newline(body),
                updated_at: 1_700_000_000_000 + st.clock,
            };
            let id = r.id.clone();
            st.requirements.push(r);
            return id_text(&id);
        }
        let given_schema = match need(&a.schema, "schema (for a schema artifact)") {
            Ok(s) => s.to_string(),
            Err(e) => return e,
        };
        let p: ArtifactParams = match &a.params {
            Some(v) if v.is_object() => match serde_json::from_value(v.clone()) {
                Ok(p) => p,
                Err(e) => return failed(format!("params: {e}")),
            },
            Some(_) => return failed("params must be an object".into()),
            None => return failed("params is required".into()),
        };
        let Some(body) = p.body.clone() else {
            return failed("params.body is required".into());
        };
        let change = match need(&p.change, "params.change (for a schema artifact)") {
            Ok(c) => c.to_string(),
            Err(e) => return e,
        };
        let mut st = self.state.lock().unwrap();
        let Some((_, schema)) = st.changes.iter().find(|(n, _)| *n == change).cloned() else {
            return failed(format!("change {change:?} does not exist in the store"));
        };
        if given_schema != schema {
            return failed(format!(
                "schema {given_schema:?} is not the schema {schema:?} of change {change:?}"
            ));
        }
        if !MOCK_SCHEMA_ARTIFACTS.contains(&artifact.as_str()) {
            return failed(format!(
                "artifact {artifact:?} is not defined by the schema {schema:?} of change {change:?}"
            ));
        }
        if artifact == "specs" && p.capability.as_deref().unwrap_or_default().is_empty() {
            return failed("capability is required for specs".into());
        }
        let requirement = match a.requirement.as_deref().filter(|r| !r.is_empty()) {
            Some(r) => r.to_string(),
            None => {
                return failed(format!(
                    "requirement is required for {artifact}: the id of the requirement of change {change}"
                ))
            }
        };
        let store_of = a.store.clone().unwrap_or_default();
        match st
            .requirements
            .iter()
            .find(|r| r.id == requirement && r.store == store_of)
        {
            None => return failed(format!("no requirement with id {requirement:?}")),
            Some(r) if r.change.as_deref() != Some(change.as_str()) => {
                return failed(format!(
                    "requirement {requirement:?} has change {:?}, not {change:?}",
                    r.change
                ))
            }
            Some(_) => {}
        }
        st.clock += 1;
        let id = uuid::Uuid::new_v4().to_string();
        let doc = Doc {
            id: id.clone(),
            store: a.store.clone().unwrap_or_default(),
            artifact: artifact.clone(),
            change: change.clone(),
            capability: p.capability.clone(),
            body: with_newline(body),
            updated_at: 1_700_000_000_000 + st.clock,
        };
        st.docs.push(doc);
        st.artifacts.push((artifact, change, p.capability.clone()));
        id_text(&id)
    }

    #[tool(description = "create a change")]
    async fn change(&self, Parameters(a): Parameters<ChangeArgs>) -> CallToolResult {
        self.received.push("change", a.name.as_deref());
        if let Err(e) = need(&a.store, "store") {
            return e;
        }
        match need(&a.operation, "operation") {
            Ok("new") => {}
            Ok(other) => return failed(format!("operation {other:?} is not modelled")),
            Err(e) => return e,
        }
        let name = match need(&a.name, "name") {
            Ok(n) => n.to_string(),
            Err(e) => return e,
        };
        if a.goal.is_some() == a.requirement.is_some() {
            return failed("new needs exactly one of requirement and goal".into());
        }
        if name == "hang" {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let store = a.store.clone().unwrap_or_default();
        let mut st = self.state.lock().unwrap();
        if st.changes.iter().any(|(n, _)| *n == name) {
            return failed(format!("Change '{name}' already exists"));
        }
        if let Some(id) = &a.requirement {
            match st
                .requirements
                .iter()
                .find(|r| r.id == *id && r.store == store)
            {
                None => return failed(format!("no requirement with id {id:?}")),
                Some(r) if r.change.is_some() => {
                    return failed(format!("requirement {id:?} already has a change"))
                }
                Some(_) => {}
            }
        }
        let schema = a.schema.clone().unwrap_or_else(|| "spec-driven".into());
        st.changes.push((name.clone(), schema));
        st.clock += 1;
        let at = 1_700_000_000_000 + st.clock;
        let id = match &a.requirement {
            Some(id) => {
                let r = st.requirements.iter_mut().find(|r| r.id == *id).unwrap();
                r.change = Some(name.clone());
                r.updated_at = at;
                id.clone()
            }
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                st.requirements.push(Requirement {
                    id: id.clone(),
                    store,
                    title: name.clone(),
                    status: "draft".into(),
                    legacy: false,
                    change: Some(name.clone()),
                    body: with_newline(a.goal.clone().unwrap_or_default()),
                    updated_at: at,
                });
                id
            }
        };
        ok(
            serde_json::json!({ "change": name, "requirement": id }).to_string(),
            "",
        )
    }

    #[tool(description = "update a requirement")]
    async fn update(&self, Parameters(a): Parameters<UpdateArgs>) -> CallToolResult {
        self.received.push("update", a.id.as_deref());
        if let Err(e) = need(&a.store, "store") {
            return e;
        }
        match need(&a.artifact, "artifact") {
            Ok("requirement") => {}
            Ok(other) => {
                return failed(format!("artifact must be requirement: {other:?}"));
            }
            Err(e) => return e,
        }
        let id = match need(&a.id, "id") {
            Ok(i) => i.to_string(),
            Err(e) => return e,
        };
        if a.schema.is_some() {
            return failed(NO_SCHEMA.into());
        }
        let inputs = a.given();
        let given: Vec<String> = match &a.params {
            Some(serde_json::Value::Object(m)) => m.keys().cloned().collect(),
            _ => Vec::new(),
        };
        let p = match requirement_params(&a.params) {
            Ok(p) => p,
            Err(e) => return e,
        };
        if p.steps.is_none() && p.tags.is_none() && p.title.is_none() && p.body.is_none() {
            return failed("params needs at least one of steps, tags, title, body".into());
        }
        let a = UpdateIn {
            store: a.store,
            status: p.steps,
            change: None,
            title: p.title,
            body: p.body,
        };
        let empty = |v: &Option<String>| v.as_deref() == Some("");
        if empty(&a.status) || empty(&a.title) {
            return failed("steps and title must not be empty".into());
        }
        let store = a.store.clone().unwrap_or_default();
        let (hang, fail) = {
            let mut st = self.state.lock().unwrap();
            if !st
                .requirements
                .iter()
                .any(|r| r.id == id && r.store == store)
            {
                return failed(format!("no requirement with id {id:?}"));
            }
            st.updates.push(UpdateCall {
                store: store.clone(),
                id: id.clone(),
                inputs: inputs.clone(),
                params: given.clone(),
                status: a.status.clone(),
                change: a.change.clone(),
                title: a.title.clone(),
                body: a.body.clone(),
            });
            let key = (id.clone(), a.status.clone().unwrap_or_default());
            (st.hang_status.contains(&key), st.fail_status.contains(&key))
        };
        let hook = self.state.lock().unwrap().on_update.0.clone();
        if let Some(h) = hook {
            h(&UpdateCall {
                store: store.clone(),
                id: id.clone(),
                inputs: inputs.clone(),
                params: given.clone(),
                status: a.status.clone(),
                change: a.change.clone(),
                title: a.title.clone(),
                body: a.body.clone(),
            });
        }
        if fail {
            return failed("update refused".into());
        }
        if hang || a.title.as_deref() == Some("hang") {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let mut st = self.state.lock().unwrap();
        st.clock += 1;
        let at = 1_700_000_000_000 + st.clock;
        let r = st.requirements.iter_mut().find(|r| r.id == id).unwrap();
        if let Some(v) = a.status {
            r.status = v;
        }
        if let Some(v) = a.change {
            r.change = Some(v);
        }
        if let Some(v) = a.title {
            r.title = v;
        }
        if let Some(v) = a.body {
            r.body = v;
        }
        r.updated_at = at;
        id_text(&id)
    }

    #[tool(description = "show the requirement, proposal or specs of a change")]
    async fn show(&self, Parameters(a): Parameters<ShowArgs>) -> CallToolResult {
        self.show_inner(ShowIn {
            store: a.store,
            id: None,
            change: a.change,
            artifact: a.artifact,
            capability: a.capability,
        })
        .await
    }

    async fn show_inner(&self, a: ShowIn) -> CallToolResult {
        match (&a.id, &a.change) {
            (Some(id), c) => self.received.push(
                "show",
                Some(&format!(
                    "id={id}{}",
                    if c.is_some() { "+change" } else { "" }
                )),
            ),
            (None, c) => self.received.push("show", c.as_deref()),
        }
        let store = match need(&a.store, "store") {
            Ok(x) => x.to_string(),
            Err(e) => return e,
        };
        if let Some(id) = a.id.clone() {
            return self.show_by_id(&store, &id, &a).await;
        }
        let change = match need(&a.change, "change") {
            Ok(x) => x.to_string(),
            Err(e) => return e,
        };
        let artifact = match need(&a.artifact, "artifact") {
            Ok(x) => x.to_string(),
            Err(e) => return e,
        };
        let hang = {
            let mut st = self.state.lock().unwrap();
            st.shows.push((store.clone(), artifact.clone()));
            st.show_hang
        };
        if hang {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let st = self.state.lock().unwrap();
        match artifact.as_str() {
            "requirement" => {
                let mine: Vec<&Requirement> = st
                    .requirements
                    .iter()
                    .filter(|r| r.store == store && r.change.as_deref() == Some(&change))
                    .filter(|r| !st.show_omit.contains(&r.id))
                    .collect();
                if mine.is_empty() {
                    return failed(format!(
                        "No requirement of change {change} in store {store}"
                    ));
                }
                let items: Vec<serde_json::Value> = mine
                    .iter()
                    .map(|r| {
                        serde_json::json!({
                            "id": r.id, "title": r.title, r.state_key(): r.status,
                            "change": change, "updatedAt": r.updated_at, "body": r.body
                        })
                    })
                    .collect();
                ok(serde_json::json!({ "requirements": items }).to_string(), "")
            }
            "proposal" | "specs" => {
                let capability = if artifact == "specs" {
                    match need(&a.capability, "capability (for specs)") {
                        Ok(c) => Some(c.to_string()),
                        Err(e) => return e,
                    }
                } else {
                    None
                };
                let found = st.docs.iter().find(|d| {
                    d.store == store
                        && d.change == change
                        && d.artifact == artifact
                        && d.capability == capability
                });
                let Some(d) = found else {
                    return failed(format!("no {artifact} of change {change:?}"));
                };
                let mut o = serde_json::json!({
                    "id": d.id, "change": d.change, "updatedAt": d.updated_at, "body": d.body
                });
                if let Some(c) = &d.capability {
                    o["capability"] = c.clone().into();
                }
                if st.show_without_body {
                    o.as_object_mut().unwrap().remove("body");
                }
                ok(o.to_string(), "")
            }
            other => failed(format!(
                "artifact must be one of requirement, proposal, specs: {other:?}"
            )),
        }
    }

    /// As the real one: an artifact whose document the called store has is
    /// `done` (the file is there), else `ready`.
    #[tool(description = "status")]
    async fn status(&self, Parameters(a): Parameters<StatusArgs>) -> CallToolResult {
        let (names, written, omit, words, refused, unreadable, change) = {
            let mut st = self.state.lock().unwrap();
            st.status_stores.push(a.store.clone());
            st.status_requirements.push(a.requirement.clone());
            let change = st
                .requirements
                .iter()
                .find(|r| r.id == a.requirement)
                .and_then(|r| r.change.clone());
            let names: Vec<String> = st.changes.iter().map(|(n, _)| n.clone()).collect();
            let written: Vec<(String, String)> = st
                .docs
                .iter()
                .filter(|d| d.store == a.store)
                .map(|d| (d.change.clone(), d.artifact.clone()))
                .collect();
            (
                names,
                written,
                st.status_omit.clone(),
                st.status_words.clone(),
                st.status_refused,
                st.status_unreadable,
                change,
            )
        };
        let Some(change) = change else {
            return failed(format!(
                "requirement {:?} not found or has no change",
                a.requirement
            ));
        };
        let mut args = vec!["--change".to_string(), change];
        args.extend(a.args.unwrap_or_else(|| vec!["--json".into()]));
        let answer = status_result(&names, &written, &omit, &words, &self.received, args).await;
        if refused {
            failed(STATUS_REFUSED.to_string())
        } else if unreadable {
            ok(STATUS_UNREADABLE.to_string(), "")
        } else {
            answer
        }
    }
}

impl MockV2 {
    /// 2.1.0 `show` by `id`: one requirement, a draft without a change too.
    /// `change` / `capability` sent with it must agree with the document.
    async fn show_by_id(&self, store: &str, id: &str, a: &ShowIn) -> CallToolResult {
        let artifact = match need(&a.artifact, "artifact") {
            Ok(x) => x.to_string(),
            Err(e) => return e,
        };
        if self.state.lock().unwrap().show_hang {
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
        let st = self.state.lock().unwrap();
        if artifact != "requirement" {
            let Some(d) = st.docs.iter().find(|d| d.id == id && d.store == store) else {
                return failed(format!("no document with id {id:?}"));
            };
            if d.artifact != artifact {
                return failed(format!(
                    "document {id} is a {}, not a {artifact}",
                    d.artifact
                ));
            }
            if let Some(c) = &a.change {
                if *c != d.change {
                    return failed(format!(
                        "change {c:?} does not match the document's change {:?}",
                        d.change
                    ));
                }
            }
            let mut o = serde_json::json!({
                "id": d.id, "change": d.change, "updatedAt": d.updated_at, "body": d.body
            });
            if let Some(c) = &d.capability {
                o["capability"] = c.clone().into();
            }
            return ok(o.to_string(), "");
        }
        let found = st
            .requirements
            .iter()
            .find(|r| r.id == id && r.store == store && !st.show_omit.contains(&r.id));
        let Some(r) = found else {
            return failed(format!("No requirement {id} in store {store}"));
        };
        if let Some(c) = &a.change {
            if r.change.as_deref() != Some(c.as_str()) {
                return failed(format!(
                    "change {c:?} does not match the requirement's change {:?}",
                    r.change
                ));
            }
        }
        if a.capability.is_some() {
            return failed("capability does not match: a requirement has none".into());
        }
        ok(
            serde_json::json!({ "requirements": [{
                "id": r.id, "title": r.title, r.state_key(): r.status,
                "change": r.change, "updatedAt": r.updated_at, "body": r.body
            }] })
            .to_string(),
            "",
        )
    }
}

/// The `show` of 2.1.0 (input schema: `id` too; required `store`, `artifact`).
#[tool_router(router = tool_router_v21)]
impl MockV2 {
    #[tool(name = "show", description = "show a document by id or by change")]
    async fn show_v21(&self, Parameters(a): Parameters<ShowArgsV21>) -> CallToolResult {
        self.show_inner(ShowIn {
            store: Some(a.store),
            id: a.id,
            change: a.change,
            artifact: Some(a.artifact),
            capability: a.capability,
        })
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MockV2 {
    /// 2.0.0 still says version "1.0.0" here: the form is told by the tools it
    /// offers. 2.1.0 says "2.1.0" (and its `show` takes `id`).
    fn get_info(&self) -> ServerConfig {
        let version = if self.state.lock().unwrap().show_by_id {
            "2.1.0"
        } else {
            "1.0.0"
        };
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(rmcp::model::Implementation::new("openspec-mcp", version))
    }
}

/// A `list` whose input schema names neither `artifact` nor `args` (its form
/// cannot be told) and that refuses what it does not understand.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct OddArgs {
    pub store: Option<String>,
}

#[derive(Clone)]
pub struct MockOdd {
    pub received: Received,
    pub tool_router: ToolRouter<Self>,
}

impl MockOdd {
    pub fn new(received: Received) -> Self {
        MockOdd {
            received,
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_router]
impl MockOdd {
    #[tool(description = "list of an unknown form")]
    async fn list(&self, Parameters(_): Parameters<OddArgs>) -> CallToolResult {
        self.received.push("list", None);
        failed("the input of list is not understood".into())
    }
}

#[tool_handler]
impl ServerHandler for MockOdd {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

// ------------------------------------------------- the form before `params`

/// `create` of an openspec-mcp from before 4.0.0: a requirement's items on the
/// top level, no `params`.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct CreateFlatArgs {
    pub store: Option<String>,
    pub artifact: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
    pub status: Option<String>,
    pub change: Option<String>,
}

/// `update` of the same: the items on the top level, no `params`.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct UpdateFlatArgs {
    pub store: Option<String>,
    pub artifact: Option<String>,
    pub id: Option<String>,
    pub status: Option<String>,
    pub change: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
}

/// Tools `list` and `status` as [`MockV2`] (on its state), and `create` and
/// `update` whose input schema does not name `params`. A `create` or `update`
/// it gets is recorded and changes nothing.
#[derive(Clone)]
pub struct MockFlat {
    pub inner: MockV2,
    pub received: Received,
    pub tool_router: ToolRouter<Self>,
}

impl MockFlat {
    pub fn with_state(state: Arc<Mutex<StateV2>>, received: Received) -> Self {
        MockFlat {
            inner: MockV2::with_state(state, received.clone()),
            received,
            tool_router: Self::tool_router(),
        }
    }
}

#[tool_router]
impl MockFlat {
    #[tool(description = "list changes or requirements")]
    async fn list(&self, Parameters(a): Parameters<ListArgsV2>) -> CallToolResult {
        self.received.push("list", a.artifact.as_deref());
        self.inner.list_inner(a)
    }

    #[tool(description = "create (items on the top level)")]
    async fn create(&self, Parameters(a): Parameters<CreateFlatArgs>) -> CallToolResult {
        self.received.push("create", a.artifact.as_deref());
        id_text("00000000-0000-0000-0000-000000000001")
    }

    #[tool(description = "update (items on the top level)")]
    async fn update(&self, Parameters(a): Parameters<UpdateFlatArgs>) -> CallToolResult {
        self.received.push("update", a.id.as_deref());
        id_text(a.id.as_deref().unwrap_or_default())
    }

    #[tool(description = "status")]
    async fn status(&self, Parameters(a): Parameters<StatusArgs>) -> CallToolResult {
        status_result(
            &[],
            &[],
            &[],
            &[],
            &self.received,
            a.args.unwrap_or_default(),
        )
        .await
    }
}

#[tool_handler]
impl ServerHandler for MockFlat {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

/// A [`MockV2`] on a real port, in its own runtime (stopped when dropped).
pub struct MockV2Server {
    pub url: String,
    pub state: Arc<Mutex<StateV2>>,
    pub received: Received,
    rt: Option<tokio::runtime::Runtime>,
}

impl MockV2Server {
    pub fn start() -> MockV2Server {
        use rmcp::transport::streamable_http_server::{
            session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let state = Arc::new(Mutex::new(StateV2::default()));
        let received = Received::default();
        let (st, rc) = (state.clone(), received.clone());
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        rt.spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            let router = axum::Router::new().nest_service(
                "/mcp",
                StreamableHttpService::<MockV2, LocalSessionManager>::new(
                    move || Ok(MockV2::with_state(st.clone(), rc.clone())),
                    Default::default(),
                    StreamableHttpServerConfig::default(),
                ),
            );
            axum::serve(listener, router).await.unwrap();
        });
        MockV2Server {
            url: format!("http://127.0.0.1:{port}/mcp"),
            state,
            received,
            rt: Some(rt),
        }
    }

    /// How many requirements the mock keeps.
    pub fn requirement_count(&self) -> usize {
        self.state.lock().unwrap().requirements.len()
    }
}

impl Drop for MockV2Server {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl Requirement {
    /// The item that carries the state in `list` and `show`: `steps`, or
    /// `status` for a requirement written before 5.0.0.
    pub fn state_key(&self) -> &'static str {
        if self.legacy {
            "status"
        } else {
            "steps"
        }
    }
}
