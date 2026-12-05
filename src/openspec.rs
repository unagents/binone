//! Boundary to the stand-alone openspec-mcp: binone is an MCP client
//! (Streamable HTTP, rmcp) of the endpoint named in the configuration.
//!
//! - No endpoint configured: the boundary stays "not connected"
//!   ([`from_config`] returns `None`).
//! - Endpoint configured but unreachable / dropped / not answering: the call
//!   fails with `ExternalUnavailable { reason: ConnectionFailed }`. Nothing else
//!   in binone is affected.
//! - `create`, `change`, `update` (and the old `new`) change state in
//!   openspec-mcp and cannot be redone. Once their request may have been sent, a
//!   missing answer (connection lost, or time limit), or an answer that cannot
//!   be read, is `ExternalOutcomeUnknown`: it is never resent automatically. A
//!   failure before sending (cannot connect, the tool list cannot be fetched)
//!   stays `ExternalUnavailable`. A failure that cannot be placed before or
//!   after sending counts as "after". `isError: true` is the other side's
//!   failure ([`OpenspecError::ToolFailed`]), never "unknown". `list` and
//!   `status` only read, so they stay `ExternalUnavailable`.
//! - openspec-mcp comes in two forms. The 1.0.0 form offers `list` (input
//!   `store`, `args`), `new`, `status`. The newer form offers `list` (input
//!   `store`, `artifact`, `filter`), `create`, `change`, `update`, `show`,
//!   `status`.
//!   Before a new operation is sent, the tool list (with each tool's input
//!   schema) is read once per connection. An operation whose tool is not
//!   offered, or that would send an item the tool's schema does not name
//!   (a tool whose schema names no item is not judged), is not sent: it
//!   fails with [`OpenspecError::NotSupported`] (kind `unsupported_by_openspec_mcp`) that names what is missing.
//! - `show` (requirement, proposal, specs) and the `status` of one change are
//!   read the same way: not sent when the tool is not offered.
//! - A connection is made when a call needs it and dropped when a call shows it
//!   is broken; the next call connects again. There is no reconnect loop.
//! - Every connect and every call has a time limit.
//! - Operations that need something openspec-mcp does not have yet are refused
//!   with `ExternalUnavailable { reason: Refused }` whose detail starts with
//!   `unsupported_by_openspec_mcp`. They are never turned into an empty
//!   answer or "done". openspec-mcp keeps no history, so none is asked for.
//!
//! No header is sent by default. [`OpenSpecRemote::with_header_hook`] is the
//! insertion point for headers added at connect time (the names and shape of
//! the schema-discovery header are not decided here).

use crate::boundary::OpenSpecClient;
use crate::config::{Config, OpenSpecSection};
use crate::error::{CoreError, ExternalService, Result, UnavailableReason};
use crate::model::RequestId;
use async_trait::async_trait;
use http::{HeaderName, HeaderValue};
use rmcp::model::{CallToolRequestParams, ClientConfig, ProtocolVersion};
use rmcp::service::{Peer, RoleClient, RunningService, ServiceError, ServiceExt};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

/// Returns the headers to add to a new connection. Called on every connect.
pub type HeaderHook = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

/// What openspec-mcp cannot do yet (no tool for it in either form).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    SchemaGet,
    SchemaRegister,
    InstructionGet,
    ArtifactRegister,
    ConversationLinkRegister,
    ConversationLinkGet,
}

/// Every unsupported operation.
pub const UNSUPPORTED_OPERATIONS: [Operation; 6] = [
    Operation::SchemaGet,
    Operation::SchemaRegister,
    Operation::InstructionGet,
    Operation::ArtifactRegister,
    Operation::ConversationLinkRegister,
    Operation::ConversationLinkGet,
];

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::SchemaGet => "schema_get",
            Self::SchemaRegister => "schema_register",
            Self::InstructionGet => "instruction_get",
            Self::ArtifactRegister => "artifact_register",
            Self::ConversationLinkRegister => "conversation_link_register",
            Self::ConversationLinkGet => "conversation_link_get",
        }
    }

    /// What openspec-mcp lacks for this operation.
    pub fn missing(self) -> &'static str {
        match self {
            Self::SchemaGet => "a tool that returns a schema",
            Self::SchemaRegister => "a tool that registers a custom schema",
            Self::InstructionGet => "an instruction tool (only list/new/status are exposed)",
            Self::ArtifactRegister => "an artifact registration entry",
            Self::ConversationLinkRegister | Self::ConversationLinkGet => {
                "a request/conversation-id link"
            }
        }
    }
}

/// Failures of a call, distinguishable by the caller.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum OpenspecError {
    /// Could not connect. Nothing was sent.
    #[error("openspec-mcp unavailable: {0}")]
    Unavailable(String),
    /// The connection broke after the call began (the request may have been sent).
    #[error("openspec-mcp connection lost during `{tool}`: {detail}")]
    ConnectionLost { tool: &'static str, detail: String },
    /// No answer within the time limit.
    #[error("openspec-mcp did not answer `{tool}` within {limit:?}")]
    Timeout { tool: &'static str, limit: Duration },
    /// openspec-mcp answered and reported a failure.
    #[error("openspec-mcp tool failed: {0}")]
    ToolFailed(String),
    /// The operation needs something openspec-mcp does not have (yet).
    #[error("openspec-mcp does not support `{}`: missing {}", .0.name(), .0.missing())]
    Unsupported(Operation),
    /// openspec-mcp 未対応: the connected openspec-mcp does not offer a tool or an
    /// input this call needs. Nothing was sent (except when the form of `list`
    /// could not be told and the call itself was refused: `detail` says so).
    #[error("openspec-mcp 未対応: {missing}{detail}")]
    NotSupported { missing: String, detail: String },
    /// The call succeeded but its answer does not fit what binone reads.
    #[error("openspec-mcp answer of `{tool}` cannot be read: {detail}")]
    BadAnswer { tool: &'static str, detail: String },
}

/// Tools whose call changes state in openspec-mcp (cannot be redone).
const STATE_CHANGING_TOOLS: [&str; 4] = ["new", "create", "change", "update"];

impl OpenspecError {
    /// The single rule for the state-changing tools (`create`, `change`,
    /// `update`, `new`): once the request may have been sent, a lost answer
    /// (connection lost or time limit) or an unreadable answer means the
    /// outcome is unknown. Everything else (cannot connect, reads, tool
    /// failures, unsupported) is not.
    pub fn outcome_unknown(&self) -> bool {
        match self {
            Self::Timeout { tool, .. }
            | Self::ConnectionLost { tool, .. }
            | Self::BadAnswer { tool, .. } => STATE_CHANGING_TOOLS.contains(tool),
            _ => false,
        }
    }

    /// Stable kind string.
    pub fn kind(&self) -> &'static str {
        if self.outcome_unknown() {
            return "external_outcome_unknown";
        }
        match self {
            Self::Unavailable(_) | Self::ConnectionLost { .. } | Self::Timeout { .. } => {
                "external_unavailable"
            }
            Self::ToolFailed(_) => "external_tool_failed",
            Self::Unsupported(_) | Self::NotSupported { .. } => "unsupported_by_openspec_mcp",
            Self::BadAnswer { .. } => "external_bad_answer",
        }
    }
}

impl From<OpenspecError> for CoreError {
    fn from(e: OpenspecError) -> Self {
        let service = ExternalService::OpenSpec;
        if e.outcome_unknown() {
            // these tools change state: a lost answer may mean it was done.
            return CoreError::ExternalOutcomeUnknown {
                service,
                detail: e.to_string(),
            };
        }
        match &e {
            OpenspecError::Unavailable(_)
            | OpenspecError::ConnectionLost { .. }
            | OpenspecError::Timeout { .. } => CoreError::ExternalUnavailable {
                service,
                reason: UnavailableReason::ConnectionFailed,
                detail: e.to_string(),
            },
            OpenspecError::ToolFailed(_)
            | OpenspecError::Unsupported(_)
            | OpenspecError::NotSupported { .. }
            | OpenspecError::BadAnswer { .. } => CoreError::ExternalUnavailable {
                service,
                reason: UnavailableReason::Refused,
                detail: format!("{}: {e}", e.kind()),
            },
        }
    }
}

/// Tools every form of openspec-mcp offers and binone calls.
pub const EXPECTED_TOOLS: [&str; 2] = ["list", "status"];
/// The tool of the 1.0.0 form that creates a change (deprecated, see
/// [`OpenSpecRemote::new_change`]).
pub const LEGACY_TOOLS: [&str; 1] = ["new"];
/// The tools of the newer form that change state.
pub const NEW_FORM_TOOLS: [&str; 3] = ["create", "change", "update"];

/// One tool the endpoint offers and the names of the input items its input
/// schema declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub inputs: Vec<String>,
    /// Allowed artifact selectors, when the endpoint declares an enum.
    pub artifacts: Option<Vec<String>>,
}

/// How the offered `list` takes its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListForm {
    /// `store`, `artifact`, `filter` (newer form).
    Artifact,
    /// `store`, `args` (1.0.0 form).
    Legacy,
    /// The input schema names neither `artifact` nor `args`.
    Unknown,
}

/// The tools an endpoint offers, with their declared input items.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ToolSet {
    pub tools: Vec<ToolInfo>,
}

impl ToolSet {
    pub fn get(&self, name: &str) -> Option<&ToolInfo> {
        self.tools.iter().find(|t| t.name == name)
    }

    pub fn offers(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn names(&self) -> Vec<String> {
        self.tools.iter().map(|t| t.name.clone()).collect()
    }

    /// The items among `sent` that the input schema of `tool` does not name.
    /// A tool whose schema names no item at all is not judged (its inputs are
    /// not known), so nothing is reported for it.
    pub fn lacking_inputs<'a>(
        &self,
        tool: &str,
        sent: impl IntoIterator<Item = &'a str>,
    ) -> Vec<String> {
        match self.get(tool) {
            Some(t) if !t.inputs.is_empty() => sent
                .into_iter()
                .filter(|k| !t.inputs.iter().any(|i| i == k))
                .map(str::to_string)
                .collect(),
            _ => vec![],
        }
    }

    /// Form of `list`, read from its input schema; `None` when `list` is not offered.
    pub fn list_form(&self) -> Option<ListForm> {
        let list = self.get("list")?;
        let has = |n: &str| list.inputs.iter().any(|i| i == n);
        Some(if has("artifact") {
            ListForm::Artifact
        } else if has("args") {
            ListForm::Legacy
        } else {
            ListForm::Unknown
        })
    }

    fn from_tools(tools: Vec<rmcp::model::Tool>) -> Self {
        Self {
            tools: tools
                .into_iter()
                .map(|t| ToolInfo {
                    name: t.name.to_string(),
                    artifacts: t
                        .input_schema
                        .get("properties")
                        .and_then(|p| p.get("artifact"))
                        .and_then(|a| a.get("enum"))
                        .and_then(Value::as_array)
                        .map(|values| {
                            values
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        }),
                    inputs: t
                        .input_schema
                        .get("properties")
                        .and_then(Value::as_object)
                        .map(|p| p.keys().cloned().collect())
                        .unwrap_or_default(),
                })
                .collect(),
        }
    }
}

/// Result of comparing the offered tool names with what binone calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCheck {
    /// Every tool name the endpoint offers, in the order it gave them.
    pub offered: Vec<String>,
    /// Names binone calls that the endpoint does not offer: [`EXPECTED_TOOLS`]
    /// that are absent, and (when `new` is not offered) the absent ones of
    /// [`NEW_FORM_TOOLS`].
    pub missing: Vec<&'static str>,
}

impl ToolCheck {
    pub fn from_offered(offered: Vec<String>) -> Self {
        let has = |n: &str| offered.iter().any(|o| o == n);
        let mut missing: Vec<&'static str> =
            EXPECTED_TOOLS.iter().copied().filter(|n| !has(n)).collect();
        if !has("new") {
            missing.extend(NEW_FORM_TOOLS.iter().copied().filter(|n| !has(n)));
        }
        Self { offered, missing }
    }

    /// Every tool binone calls is offered (the 1.0.0 form or the newer form).
    pub fn is_compatible(&self) -> bool {
        self.missing.is_empty()
    }

    /// The endpoint offers the newer form's state-changing tools.
    pub fn has_new_form(&self) -> bool {
        NEW_FORM_TOOLS
            .iter()
            .all(|n| self.offered.iter().any(|o| o == n))
    }

    /// The endpoint offers the old `new` tool.
    pub fn has_legacy_new(&self) -> bool {
        self.offered.iter().any(|o| o == "new")
    }

    /// One readable sentence for a log line or a settings screen.
    pub fn describe(&self) -> String {
        if self.is_compatible() {
            format!(
                "openspec-mcp offers all expected tools ({})",
                self.offered.join(", ")
            )
        } else {
            format!(
                "openspec-mcp lacks the tool(s) binone calls: {} (it offers: {})",
                self.missing.join(", "),
                if self.offered.is_empty() {
                    "none".to_string()
                } else {
                    self.offered.join(", ")
                }
            )
        }
    }
}

#[derive(Debug, Clone)]
pub struct RemoteConfig {
    /// Streamable HTTP endpoint of openspec-mcp.
    pub endpoint: String,
    pub connect_timeout: Duration,
    pub call_timeout: Duration,
    /// Store id passed to every tool call.
    pub store: String,
}

impl RemoteConfig {
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self::from_section(&OpenSpecSection {
            endpoint: Some(endpoint.into()),
            ..Default::default()
        })
        .expect("endpoint given")
    }

    fn from_section(s: &OpenSpecSection) -> Option<Self> {
        Some(Self {
            endpoint: s.endpoint.clone()?,
            connect_timeout: Duration::from_millis(s.connect_timeout_ms),
            call_timeout: Duration::from_millis(s.call_timeout_ms),
            store: s.store.clone(),
        })
    }
}

/// One change as `list` reports it (fields binone does not use are ignored).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ChangeSummary {
    pub name: String,
}

/// One artifact of a change as `status` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ArtifactStatus {
    pub id: String,
    pub status: String,
}

/// A change as `status` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangeStatus {
    pub change_name: String,
    #[serde(default)]
    pub is_complete: Option<bool>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactStatus>,
}

/// Read the text of a `list` call: `{"changes":[{"name":..}]}` or `[{"name":..}]`.
/// The error says which part did not fit.
pub fn parse_change_list(text: &str) -> std::result::Result<Vec<ChangeSummary>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| {
        format!(
            "`list` answered text that is not JSON ({e}): {}",
            head(text)
        )
    })?;
    let items = match &v {
        Value::Array(_) => v.clone(),
        Value::Object(o) => o.get("changes").cloned().ok_or_else(|| {
            format!(
                "`list` answered a JSON object without the item `changes` (items: {})",
                o.keys().cloned().collect::<Vec<_>>().join(", ")
            )
        })?,
        _ => {
            return Err(format!(
                "`list` answered JSON that is neither an array nor an object: {}",
                head(text)
            ))
        }
    };
    serde_json::from_value(items)
        .map_err(|e| format!("`list` items do not fit binone's change (needs `name`): {e}"))
}

/// Read the text of a `status` call.
pub fn parse_change_status(text: &str) -> std::result::Result<ChangeStatus, String> {
    serde_json::from_str(text).map_err(|e| {
        format!("`status` answer does not fit binone's change status (needs `changeName`; optional `isComplete`, `artifacts[{{id,status}}]`): {e}; answer: {}", head(text))
    })
}

/// One requirement as `list` (artifact `requirement`) reports it. The body is
/// not part of the list; an item that is absent from the answer is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequirementSummary {
    pub id: String,
    /// All store memberships returned by list (9.0.0+).
    #[serde(default)]
    pub store: Vec<String>,
    #[serde(default)]
    pub title: Option<String>,
    /// The state before openspec-mcp 5.0.0 (`status`); only a requirement
    /// that was written before has it. Read through [`state`](Self::state).
    #[serde(default)]
    pub status: Option<String>,
    /// The state since openspec-mcp 5.0.0.
    #[serde(default)]
    pub steps: Option<String>,
    #[serde(default)]
    pub change: Option<String>,
    /// Milliseconds.
    #[serde(default)]
    pub updated_at: Option<i64>,
}

/// The state of a requirement: `steps`, else the old `status`, else `draft`
/// (an absent or empty item counts as not there).
pub fn requirement_state<'a>(steps: Option<&'a str>, status: Option<&'a str>) -> &'a str {
    [steps, status]
        .into_iter()
        .flatten()
        .find(|v| !v.is_empty())
        .unwrap_or("draft")
}

impl RequirementSummary {
    /// See [`requirement_state`].
    pub fn state(&self) -> &str {
        requirement_state(self.steps.as_deref(), self.status.as_deref())
    }
}

impl RequirementDoc {
    /// See [`requirement_state`].
    pub fn state(&self) -> &str {
        requirement_state(self.steps.as_deref(), self.status.as_deref())
    }
}

/// Read the text of a requirement `list`: `{"requirements":[{id,..}]}`.
pub fn parse_requirement_list(text: &str) -> std::result::Result<Vec<RequirementSummary>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| {
        format!(
            "`list` answered text that is not JSON ({e}): {}",
            head(text)
        )
    })?;
    let items = v
        .as_object()
        .and_then(|o| o.get("requirements"))
        .cloned()
        .ok_or_else(|| {
            format!(
                "`list` (requirement) answered JSON without the item `requirements`: {}",
                head(text)
            )
        })?;
    serde_json::from_value(items).map_err(|e| {
        format!("`list` (requirement) items do not fit binone's requirement (needs `id`): {e}")
    })
}

/// One requirement as `show` (artifact `requirement`) reports it: the items of
/// the list, and the body.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequirementDoc {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    /// The state before openspec-mcp 5.0.0 (`status`); only a requirement
    /// that was written before has it. Read through [`state`](Self::state).
    #[serde(default)]
    pub status: Option<String>,
    /// The state since openspec-mcp 5.0.0.
    #[serde(default)]
    pub steps: Option<String>,
    #[serde(default)]
    pub change: Option<String>,
    /// Milliseconds.
    #[serde(default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub body: String,
}

/// A `proposal` or one `specs` document as `show` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDoc {
    pub id: String,
    #[serde(default)]
    pub change: Option<String>,
    /// `specs` only.
    #[serde(default)]
    pub capability: Option<String>,
    /// Milliseconds.
    #[serde(default)]
    pub updated_at: Option<i64>,
    #[serde(default)]
    pub body: String,
}

/// Read the text of a requirement `show`: `{"requirements":[{id,..,body}]}`.
pub fn parse_requirement_show(text: &str) -> std::result::Result<Vec<RequirementDoc>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| {
        format!(
            "`show` answered text that is not JSON ({e}): {}",
            head(text)
        )
    })?;
    let items = v
        .as_object()
        .and_then(|o| o.get("requirements"))
        .cloned()
        .ok_or_else(|| {
            format!(
                "`show` (requirement) answered JSON without the item `requirements`: {}",
                head(text)
            )
        })?;
    serde_json::from_value(items).map_err(|e| {
        format!("`show` (requirement) items do not fit binone's requirement (needs `id`): {e}")
    })
}

/// Read the text of a `show` of `proposal` or `specs`: one object.
pub fn parse_artifact_show(text: &str) -> std::result::Result<ArtifactDoc, String> {
    serde_json::from_str(text).map_err(|e| {
        format!(
            "`show` answer does not fit binone's artifact (needs `id`): {e}; answer: {}",
            head(text)
        )
    })
}

/// Exact-match filter of `list`: keeps the items whose `key` item equals `value`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub key: String,
    pub value: String,
}

impl Filter {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// Input of `create` for a requirement (`title` and `body` are required).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewRequirement {
    pub title: String,
    pub body: String,
    /// openspec-mcp uses `draft` when omitted.
    pub status: Option<String>,
}

/// Input of `create` for an artifact of a change's schema (`proposal`, `specs`, ..).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewArtifact {
    pub artifact: String,
    pub change: String,
    /// The id of the requirement of `change` (openspec-mcp 7.0.0 requires it).
    pub requirement: String,
    pub body: String,
    /// Required by openspec-mcp for `specs`.
    pub capability: Option<String>,
}

/// The schema `create` names for an artifact of a change. The callers do not
/// carry the change's schema, so it is the OpenSpec default.
pub const ARTIFACT_SCHEMA: &str = "spec-driven";

/// Input of `change`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewChange {
    pub name: String,
    pub description: Option<String>,
    /// Exactly one of `goal` and `requirement` (openspec-mcp 7.0.0): `goal`
    /// makes a requirement of its own; `requirement` is the id of one that
    /// gets this change.
    pub goal: Option<String>,
    pub requirement: Option<String>,
    pub schema: Option<String>,
}

/// Input of `update` for a requirement: only the items that are `Some` are sent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequirementUpdate {
    pub status: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
}

type Args = serde_json::Map<String, Value>;

fn put(m: &mut Args, key: &str, v: &Option<String>) {
    if let Some(v) = v {
        m.insert(key.into(), Value::String(v.clone()));
    }
}

/// The id or name a state-changing tool answers. openspec-mcp 2.0.0 answers a
/// JSON object (`{"id":"<UUID>"}` for `create` and `update`, `{"change":"<name>"}`
/// for `change`); an earlier form answers bare text (or a JSON string). `key`
/// is the item to take from an object. An empty value, a missing or non-string
/// item, an object of another shape, or text that is not a single token is
/// [`OpenspecError::BadAnswer`]: nothing is made up from it.
pub fn read_answer(
    tool: &'static str,
    key: &str,
    text: &str,
) -> std::result::Result<String, OpenspecError> {
    let bad = |detail: String| OpenspecError::BadAnswer { tool, detail };
    let t = text.trim();
    let value = if t.starts_with('{') {
        let v: Value = serde_json::from_str(t)
            .map_err(|e| bad(format!("not a JSON object ({e}): {}", head(t))))?;
        match v.get(key) {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(_) => return Err(bad(format!("item `{key}` is not a string: {}", head(t)))),
            None => return Err(bad(format!("no item `{key}` in the answer: {}", head(t)))),
        }
    } else if t.starts_with('"') {
        serde_json::from_str::<String>(t)
            .map_err(|e| bad(format!("not a JSON string ({e}): {}", head(t))))?
            .trim()
            .to_string()
    } else if t.starts_with('[') {
        return Err(bad(format!("unexpected JSON array: {}", head(t))));
    } else {
        t.to_string()
    };
    if value.is_empty() {
        return Err(bad("empty answer".into()));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(bad(format!("not a single id or name: {}", head(&value))));
    }
    Ok(value)
}

/// Arguments of `status` for one change: `openspec status` takes the change
/// as the option `--change`, not as a positional argument.
pub fn status_args(change: &str) -> [&str; 3] {
    ["--change", change, "--json"]
}

/// Arguments of `status` as sent (openspec-mcp 8.0.0): the change comes from
/// the `requirement` item, so only `--json` is given.
pub const STATUS_ARGS: [&str; 1] = ["--json"];

fn head(text: &str) -> String {
    let t: String = text.chars().take(120).collect();
    if t.len() < text.len() {
        format!("{t}...")
    } else {
        t
    }
}

/// Text of a successful tool call. openspec-mcp returns the CLI's stdout as one
/// text content and, when the CLI printed anything on stderr, a further content
/// that starts with `stderr:\n`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    /// The stdout text: the only part read as JSON.
    pub text: String,
    /// The stderr text, without the `stderr:\n` label (empty when there was none).
    /// Kept for diagnostics; never read as an answer.
    pub stderr: String,
}

/// Label openspec-mcp puts in front of the CLI's stderr content.
const STDERR_LABEL: &str = "stderr:\n";

/// Split the text contents of a call into (stdout, stderr).
fn split_contents(texts: &[&str]) -> (String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    for t in texts {
        match t.strip_prefix(STDERR_LABEL) {
            Some(rest) => err.push(rest),
            None => out.push(*t),
        }
    }
    (out.join("\n"), err.join("\n"))
}

struct Conn {
    id: u64,
    client: RunningService<RoleClient, rmcp::model::InitializeRequestParams>,
}

pub struct OpenSpecRemote {
    cfg: RemoteConfig,
    headers: Option<HeaderHook>,
    /// Held while connecting (bounded by `connect_timeout`), never across a call.
    conn: tokio::sync::Mutex<Option<Conn>>,
    next_id: std::sync::atomic::AtomicU64,
    /// Tools offered by connection `id`, read once per connection.
    tools: std::sync::Mutex<Option<(u64, Arc<ToolSet>)>>,
}

/// `None` when the config names no endpoint (the boundary then stays "not connected").
pub fn from_config(config: &Config) -> Option<Arc<OpenSpecRemote>> {
    RemoteConfig::from_section(&config.openspec).map(|c| Arc::new(OpenSpecRemote::new(c)))
}

impl OpenSpecRemote {
    pub fn new(cfg: RemoteConfig) -> Self {
        Self {
            cfg,
            headers: None,
            conn: tokio::sync::Mutex::new(None),
            next_id: 1.into(),
            tools: std::sync::Mutex::new(None),
        }
    }

    /// Insertion point for headers added when a connection is made. Without it
    /// no header is sent.
    pub fn with_header_hook(mut self, hook: HeaderHook) -> Self {
        self.headers = Some(hook);
        self
    }

    /// Drop the connection (idempotent). The next call connects again.
    pub async fn shutdown(&self) {
        self.conn.lock().await.take();
    }

    /// `list` through openspec-mcp.
    pub async fn list(&self, args: &[&str]) -> std::result::Result<ToolOutput, OpenspecError> {
        self.call("list", args).await
    }

    /// `new` (1.0.0 form): the change name, then options.
    ///
    /// Deprecated: the newer form of openspec-mcp has no `new`; use
    /// [`OpenSpecRemote::create_change`]. This works only while the endpoint
    /// offers `new`; otherwise it fails with [`OpenspecError::NotSupported`]
    /// without sending anything. It will be removed.
    #[deprecated(note = "openspec-mcp drops `new`; use `create_change`")]
    pub async fn new_change(
        &self,
        args: &[&str],
    ) -> std::result::Result<ToolOutput, OpenspecError> {
        let (peer, id, set) = self.session().await?;
        require_tool(&set, "new")?;
        let Value::Object(arguments) = json!({ "store": self.cfg.store, "args": args }) else {
            unreachable!()
        };
        self.call_on(&peer, id, "new", arguments).await
    }

    /// `status`, with the CLI arguments as given (`openspec status` takes no
    /// positional argument; see [`status_args`]).
    pub async fn status_of(&self, args: &[&str]) -> std::result::Result<ToolOutput, OpenspecError> {
        self.call("status", args).await
    }

    /// `status` of the change of the requirement `requirement` in the store
    /// `store`, read into binone's type (openspec-mcp 8.0.0):
    /// `{store, requirement, args: ["--json"]}`. Like `show`, it is not
    /// sent when the endpoint offers no `status` (or one whose input lacks an
    /// item this sends): [`OpenspecError::NotSupported`]. An answer that does
    /// not fit [`ChangeStatus`] is [`OpenspecError::BadAnswer`].
    pub async fn status_of_change(
        &self,
        store: &str,
        requirement: &str,
    ) -> std::result::Result<ChangeStatus, OpenspecError> {
        let mut a = Args::new();
        a.insert("requirement".into(), requirement.into());
        a.insert("args".into(), json!(STATUS_ARGS));
        let text = self.read_call_in(store, "status", a).await?;
        parse_change_status(&text).map_err(|detail| OpenspecError::BadAnswer {
            tool: "status",
            detail,
        })
    }

    /// Requirements of the store (no body). `filter` keeps the items whose
    /// `key` item equals `value`; a `key` no item has gives an empty list.
    pub async fn list_requirements(
        &self,
        filter: Option<&Filter>,
    ) -> std::result::Result<Vec<RequirementSummary>, OpenspecError> {
        self.list_requirements_in(&self.cfg.store, filter).await
    }

    /// [`OpenSpecRemote::list_requirements`] in the store `store`.
    pub async fn list_requirements_in(
        &self,
        store: &str,
        filter: Option<&Filter>,
    ) -> std::result::Result<Vec<RequirementSummary>, OpenspecError> {
        let (peer, id, set) = self.session().await?;
        let form = require_list(&set)?;
        if form == ListForm::Legacy {
            return Err(not_supported(
                "input `artifact` of `list` (it takes `args`)",
                &set,
            ));
        }
        let out = self
            .list_artifact(&peer, id, &set, store, "requirement", filter, form)
            .await?;
        parse_requirement_list(&out.text).map_err(|detail| OpenspecError::BadAnswer {
            tool: "list",
            detail,
        })
    }

    /// Changes of the store. Against the 1.0.0 form (`list` takes `args`) this
    /// calls `list` with `["--json"]`, which lists changes; a `filter` cannot be
    /// sent there and fails with [`OpenspecError::NotSupported`].
    pub async fn list_changes(
        &self,
        filter: Option<&Filter>,
    ) -> std::result::Result<Vec<ChangeSummary>, OpenspecError> {
        let (peer, id, set) = self.session().await?;
        let form = require_list(&set)?;
        if set
            .get("list")
            .and_then(|t| t.artifacts.as_ref())
            .is_some_and(|a| !a.iter().any(|v| v == "changes"))
        {
            if filter.is_some() {
                return Err(not_supported(
                    "change-list filter (list only accepts requirements)",
                    &set,
                ));
            }
            let names: std::collections::BTreeSet<_> = self
                .list_requirements(None)
                .await?
                .into_iter()
                .filter_map(|r| r.change)
                .filter(|c| !c.is_empty())
                .collect();
            return Ok(names
                .into_iter()
                .map(|name| ChangeSummary { name })
                .collect());
        }
        let out = if form == ListForm::Legacy {
            if filter.is_some() {
                return Err(not_supported(
                    "input `filter` of `list` (it takes `args`)",
                    &set,
                ));
            }
            let Value::Object(arguments) = json!({ "store": self.cfg.store, "args": ["--json"] })
            else {
                unreachable!()
            };
            self.call_on(&peer, id, "list", arguments).await?
        } else {
            self.list_artifact(&peer, id, &set, &self.cfg.store, "changes", filter, form)
                .await?
        };
        parse_change_list(&out.text).map_err(|detail| OpenspecError::BadAnswer {
            tool: "list",
            detail,
        })
    }

    /// `create` of a requirement. Returns the document id.
    pub async fn create_requirement(
        &self,
        r: &NewRequirement,
    ) -> std::result::Result<String, OpenspecError> {
        self.create_requirement_in(&self.cfg.store, r).await
    }

    /// [`OpenSpecRemote::create_requirement`] in the store `store`. `store` and
    /// `artifact` go on the top level; `title`, `body` and the `status`
    /// that has a value go in `params`. `change` is never sent (openspec-mcp
    /// 7.0.0 refuses it; the `change` tool links a requirement).
    pub async fn create_requirement_in(
        &self,
        store: &str,
        r: &NewRequirement,
    ) -> std::result::Result<String, OpenspecError> {
        let mut p = Args::new();
        p.insert("title".into(), r.title.clone().into());
        p.insert("body".into(), r.body.clone().into());
        put(&mut p, "steps", &r.status); // 5.0.0: `status` is refused
        let mut a = Args::new();
        a.insert("artifact".into(), "requirement".into());
        a.insert("params".into(), Value::Object(p));
        self.state_call_in(store, "create", a).await
    }

    /// `create` of an artifact of a change's schema (`proposal`, `specs`, ..).
    /// `store`, `schema` and `artifact` go on the top level; `change`, `body`
    /// and, for `specs`, `capability` go in `params` (openspec-mcp 4.x).
    /// `schema` is [`ARTIFACT_SCHEMA`]. Returns the document id.
    pub async fn create_artifact(
        &self,
        r: &NewArtifact,
    ) -> std::result::Result<String, OpenspecError> {
        let mut p = Args::new();
        p.insert("change".into(), r.change.clone().into());
        p.insert("body".into(), r.body.clone().into());
        put(&mut p, "capability", &r.capability);
        let mut a = Args::new();
        a.insert("requirement".into(), r.requirement.clone().into());
        a.insert("schema".into(), ARTIFACT_SCHEMA.into());
        a.insert("artifact".into(), r.artifact.clone().into());
        a.insert("params".into(), Value::Object(p));
        self.state_call_in(&self.cfg.store, "create", a).await
    }

    /// `change` with `operation: "new"`: create a change. Returns the change
    /// name.
    pub async fn create_change(&self, c: &NewChange) -> std::result::Result<String, OpenspecError> {
        self.create_change_in(&self.cfg.store, c).await
    }

    pub async fn create_change_in(
        &self,
        store: &str,
        c: &NewChange,
    ) -> std::result::Result<String, OpenspecError> {
        if c.goal.is_some() == c.requirement.is_some() {
            // Nothing is sent.
            return Err(OpenspecError::ToolFailed(
                "change `new` needs exactly one of requirement and goal".into(),
            ));
        }
        let mut a = Args::new();
        a.insert("operation".into(), "new".into());
        a.insert("name".into(), c.name.clone().into());
        put(&mut a, "description", &c.description);
        put(&mut a, "goal", &c.goal);
        put(&mut a, "requirement", &c.requirement);
        put(&mut a, "schema", &c.schema);
        self.state_call_in(store, "change", a).await
    }

    /// `update` of a requirement: only the items that are `Some` are sent.
    /// Returns the document id.
    pub async fn update_requirement(
        &self,
        id: &str,
        u: &RequirementUpdate,
    ) -> std::result::Result<String, OpenspecError> {
        self.update_requirement_in(&self.cfg.store, id, u).await
    }

    /// [`OpenSpecRemote::update_requirement`] in the store `store`. `store`,
    /// `artifact` and `id` go on the top level; only the items that have a
    /// value go in `params` (openspec-mcp 4.0.0).
    pub async fn update_requirement_in(
        &self,
        store: &str,
        id: &str,
        u: &RequirementUpdate,
    ) -> std::result::Result<String, OpenspecError> {
        let mut p = Args::new();
        put(&mut p, "steps", &u.status); // 5.0.0: `status` is refused
        put(&mut p, "title", &u.title);
        put(&mut p, "body", &u.body);
        let mut a = Args::new();
        a.insert("artifact".into(), "requirement".into());
        a.insert("id".into(), id.into());
        a.insert("params".into(), Value::Object(p));
        self.state_call_in(store, "update", a).await
    }

    /// `show` of the requirements of a change (with body). Fails with
    /// [`OpenspecError::NotSupported`] when the endpoint offers no `show`
    /// (or one whose input lacks an item this sends); nothing is sent then.
    pub async fn show_requirements_in(
        &self,
        store: &str,
        change: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError> {
        let mut a = Args::new();
        a.insert("change".into(), change.into());
        a.insert("artifact".into(), "requirement".into());
        let text = self.read_call_in(store, "show", a).await?;
        parse_requirement_show(&text).map_err(|detail| OpenspecError::BadAnswer {
            tool: "show",
            detail,
        })
    }

    /// Whether `show` takes `id` (its input schema names it), so that a
    /// requirement is read by id without a change. `false` when `show` is not
    /// offered or has no `id` (2.0.0 reads by change only).
    pub async fn show_takes_id(&self) -> std::result::Result<bool, OpenspecError> {
        let set = self.tool_set().await?;
        Ok(set
            .get("show")
            .is_some_and(|t| t.inputs.iter().any(|i| i == "id")))
    }

    /// `show` of one requirement by its `id` (no `change` is sent). Fails with
    /// [`OpenspecError::NotSupported`] when `show` is not offered or has no `id`.
    pub async fn show_requirement_by_id_in(
        &self,
        store: &str,
        id: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError> {
        let mut a = Args::new();
        a.insert("id".into(), id.into());
        a.insert("artifact".into(), "requirement".into());
        let text = self.read_call_in(store, "show", a).await?;
        parse_requirement_show(&text).map_err(|detail| OpenspecError::BadAnswer {
            tool: "show",
            detail,
        })
    }

    /// `show` of the one document a change has of the artifact `artifact`
    /// (e.g. `"proposal"`), read in the store `store`.
    pub async fn show_document_in(
        &self,
        store: &str,
        change: &str,
        artifact: &str,
    ) -> std::result::Result<ArtifactDoc, OpenspecError> {
        let mut a = Args::new();
        a.insert("change".into(), change.into());
        a.insert("artifact".into(), artifact.into());
        let text = self.read_call_in(store, "show", a).await?;
        parse_artifact_show(&text).map_err(|detail| OpenspecError::BadAnswer {
            tool: "show",
            detail,
        })
    }

    /// `show` of one spec (`capability`) of a change.
    pub async fn show_specs(
        &self,
        change: &str,
        capability: &str,
    ) -> std::result::Result<ArtifactDoc, OpenspecError> {
        let mut a = Args::new();
        a.insert("change".into(), change.into());
        a.insert("artifact".into(), "specs".into());
        a.insert("capability".into(), capability.into());
        let text = self.read_call_in(&self.cfg.store, "show", a).await?;
        parse_artifact_show(&text).map_err(|detail| OpenspecError::BadAnswer {
            tool: "show",
            detail,
        })
    }

    /// Names of the tools the endpoint offers (MCP `tools/list`, every page).
    pub async fn list_tools(&self) -> std::result::Result<Vec<String>, OpenspecError> {
        let (peer, id) = self.peer().await?;
        Ok(self.fetch_tools(&peer, id).await?.names())
    }

    /// Compare the endpoint's tools with the names binone uses
    /// ([`EXPECTED_TOOLS`], and `new` or [`NEW_FORM_TOOLS`]). Usable for a
    /// connection check at start-up or from a settings screen: `Ok` says what
    /// is there and what is missing; `Err` means the endpoint could not be
    /// asked at all.
    pub async fn check_tools(&self) -> std::result::Result<ToolCheck, OpenspecError> {
        Ok(ToolCheck::from_offered(self.list_tools().await?))
    }

    /// What this openspec-mcp lacks for keeping requirements: the tools
    /// `create` and `update` whose input names `params`, and a `list` that
    /// takes `artifact`. Empty = it
    /// can. `Err` = the endpoint could not be asked.
    pub async fn requirement_missing(&self) -> std::result::Result<Vec<String>, OpenspecError> {
        let set = self.tool_set().await?;
        let mut missing = Vec::new();
        for t in ["create", "update"] {
            if !set.offers(t) {
                missing.push(t.to_string());
            } else if !set.lacking_inputs(t, ["params"]).is_empty() {
                // a requirement's items are sent in `params` (as require_inputs judges)
                missing.push(format!("{t} (input `params`)"));
            }
        }
        match set.list_form() {
            None => missing.push("list".to_string()),
            Some(ListForm::Artifact) => {}
            Some(_) => missing.push("list (input `artifact`)".to_string()),
        }
        Ok(missing)
    }

    /// The tools of the connection with their input items, read once per
    /// connection (an operation that is not offered must not be sent).
    pub async fn tool_set(&self) -> std::result::Result<Arc<ToolSet>, OpenspecError> {
        Ok(self.session().await?.2)
    }

    async fn session(
        &self,
    ) -> std::result::Result<(Peer<RoleClient>, u64, Arc<ToolSet>), OpenspecError> {
        let (peer, id) = self.peer().await?;
        let cached = self
            .tools
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(cid, _)| *cid == id)
            .map(|(_, s)| s.clone());
        let set = match cached {
            Some(s) => s,
            None => self.fetch_tools(&peer, id).await?,
        };
        Ok((peer, id, set))
    }

    async fn fetch_tools(
        &self,
        peer: &Peer<RoleClient>,
        id: u64,
    ) -> std::result::Result<Arc<ToolSet>, OpenspecError> {
        const TOOL: &str = "tools/list";
        match tokio::time::timeout(self.cfg.call_timeout, peer.list_all_tools()).await {
            Err(_) => {
                self.forget(id).await;
                Err(OpenspecError::Timeout {
                    tool: TOOL,
                    limit: self.cfg.call_timeout,
                })
            }
            Ok(Err(ServiceError::McpError(e))) => Err(OpenspecError::ToolFailed(e.to_string())),
            Ok(Err(e)) => {
                self.forget(id).await;
                Err(OpenspecError::ConnectionLost {
                    tool: TOOL,
                    detail: e.to_string(),
                })
            }
            Ok(Ok(tools)) => {
                let set = Arc::new(ToolSet::from_tools(tools));
                *self.tools.lock().unwrap() = Some((id, set.clone()));
                Ok(set)
            }
        }
    }

    /// `list` with `artifact` (and `filter`). When the form of `list` could not
    /// be told, the call is made in the newer form and a refusal is reported as
    /// "not supported".
    #[allow(clippy::too_many_arguments)]
    async fn list_artifact(
        &self,
        peer: &Peer<RoleClient>,
        id: u64,
        set: &ToolSet,
        store: &str,
        artifact: &str,
        filter: Option<&Filter>,
        form: ListForm,
    ) -> std::result::Result<ToolOutput, OpenspecError> {
        let mut a = Args::new();
        a.insert("store".into(), store.into());
        a.insert("artifact".into(), artifact.into());
        if let Some(f) = filter {
            a.insert("filter".into(), json!({ "key": f.key, "value": f.value }));
        }
        match self.call_on(peer, id, "list", a).await {
            Err(OpenspecError::ToolFailed(d)) if form == ListForm::Unknown => Err(not_supported(
                &format!(
                    "input `artifact` of `list` (its input schema names neither `artifact` nor `args`; the call was refused: {d})"
                ),
                set,
            )),
            other => other,
        }
    }

    /// A reading tool checked before it is sent (`show`, `status`): check it
    /// is offered and names the items sent, send, return the answer text.
    async fn read_call_in(
        &self,
        store: &str,
        tool: &'static str,
        mut args: Args,
    ) -> std::result::Result<String, OpenspecError> {
        let (peer, id, set) = self.session().await?;
        require_tool(&set, tool)?;
        args.insert("store".into(), store.into());
        require_inputs(&set, tool, &args)?;
        Ok(self.call_on(&peer, id, tool, args).await?.text)
    }

    /// A state-changing tool of the newer form: check it is offered and names
    /// the items sent (see [`require_inputs`]), send, read the id/name.
    async fn state_call_in(
        &self,
        store: &str,
        tool: &'static str,
        mut args: Args,
    ) -> std::result::Result<String, OpenspecError> {
        let (peer, id, set) = self.session().await?;
        require_tool(&set, tool)?;
        args.insert("store".into(), store.into());
        require_inputs(&set, tool, &args)?;
        let out = self.call_on(&peer, id, tool, args).await?;
        read_answer(tool, answer_key(tool), &out.text)
    }

    async fn call(
        &self,
        tool: &'static str,
        args: &[&str],
    ) -> std::result::Result<ToolOutput, OpenspecError> {
        let (peer, id) = self.peer().await?;
        let Value::Object(arguments) = json!({ "store": self.cfg.store, "args": args }) else {
            unreachable!()
        };
        self.call_on(&peer, id, tool, arguments).await
    }

    async fn call_on(
        &self,
        peer: &Peer<RoleClient>,
        id: u64,
        tool: &'static str,
        arguments: Args,
    ) -> std::result::Result<ToolOutput, OpenspecError> {
        let request = peer.call_tool(CallToolRequestParams::new(tool).with_arguments(arguments));
        match tokio::time::timeout(self.cfg.call_timeout, request).await {
            Err(_) => {
                self.forget(id).await;
                Err(OpenspecError::Timeout {
                    tool,
                    limit: self.cfg.call_timeout,
                })
            }
            Ok(Err(ServiceError::McpError(e))) => Err(OpenspecError::ToolFailed(e.to_string())),
            Ok(Err(e)) => {
                self.forget(id).await;
                Err(OpenspecError::ConnectionLost {
                    tool,
                    detail: e.to_string(),
                })
            }
            Ok(Ok(res)) => {
                let texts: Vec<&str> = res
                    .content
                    .iter()
                    .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
                    .collect();
                if res.is_error == Some(true) {
                    // The other side failed: everything it said, stderr included.
                    Err(OpenspecError::ToolFailed(texts.join("\n")))
                } else {
                    let (text, stderr) = split_contents(&texts);
                    Ok(ToolOutput { text, stderr })
                }
            }
        }
    }

    /// The live connection, made now if there is none (or it is closed).
    async fn peer(&self) -> std::result::Result<(Peer<RoleClient>, u64), OpenspecError> {
        let mut guard = self.conn.lock().await;
        if let Some(c) = guard.as_ref() {
            if !c.client.is_closed() {
                return Ok((c.client.peer().clone(), c.id));
            }
            *guard = None;
        }
        let client = self.connect().await?;
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let peer = client.peer().clone();
        *guard = Some(Conn { id, client });
        Ok((peer, id))
    }

    /// Drop connection `id` (a newer one is left alone).
    async fn forget(&self, id: u64) {
        let mut guard = self.conn.lock().await;
        if guard.as_ref().is_some_and(|c| c.id == id) {
            *guard = None;
        }
        let mut tools = self.tools.lock().unwrap();
        if tools.as_ref().is_some_and(|(cid, _)| *cid == id) {
            *tools = None;
        }
    }

    async fn connect(
        &self,
    ) -> std::result::Result<
        RunningService<RoleClient, rmcp::model::InitializeRequestParams>,
        OpenspecError,
    > {
        let mut config = StreamableHttpClientTransportConfig::with_uri(self.cfg.endpoint.as_str())
            .reinit_on_expired_session(true);
        if let Some(hook) = &self.headers {
            let mut map = HashMap::new();
            for (k, v) in hook() {
                let name = HeaderName::from_bytes(k.as_bytes())
                    .map_err(|e| OpenspecError::Unavailable(format!("invalid header name: {e}")))?;
                let value = HeaderValue::from_str(&v).map_err(|e| {
                    OpenspecError::Unavailable(format!("invalid header value: {e}"))
                })?;
                map.insert(name, value);
            }
            config = config.custom_headers(map);
        }
        let transport = StreamableHttpClientTransport::from_config(config);
        let connected = tokio::time::timeout(
            self.cfg.connect_timeout,
            ClientConfig::default()
                .with_protocol_version(ProtocolVersion::LATEST_WITH_INITIALIZE)
                .serve(transport),
        )
        .await;
        match connected {
            Ok(Ok(client)) => Ok(client),
            Ok(Err(e)) => Err(OpenspecError::Unavailable(format!("connect failed: {e}"))),
            Err(_) => Err(OpenspecError::Unavailable(format!(
                "connect timed out after {:?}",
                self.cfg.connect_timeout
            ))),
        }
    }
}

/// The item of a state-changing tool's JSON answer that holds the value.
fn answer_key(tool: &str) -> &'static str {
    if tool == "change" {
        "change"
    } else {
        "id"
    }
}

fn not_supported(missing: &str, set: &ToolSet) -> OpenspecError {
    OpenspecError::NotSupported {
        missing: missing.to_string(),
        detail: format!(" (offered tools: {})", set.names().join(", ")),
    }
}

fn require_tool(set: &ToolSet, tool: &str) -> std::result::Result<(), OpenspecError> {
    if set.offers(tool) {
        Ok(())
    } else {
        Err(not_supported(&format!("tool `{tool}`"), set))
    }
}

/// An item the tool's input schema does not name is not sent.
fn require_inputs(
    set: &ToolSet,
    tool: &str,
    args: &Args,
) -> std::result::Result<(), OpenspecError> {
    let lacking = set.lacking_inputs(tool, args.keys().map(String::as_str));
    if lacking.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = lacking
        .iter()
        .map(|i| format!("input `{i}` of `{tool}`"))
        .collect();
    Err(not_supported(&names.join(", "), set))
}

fn require_list(set: &ToolSet) -> std::result::Result<ListForm, OpenspecError> {
    set.list_form()
        .ok_or_else(|| not_supported("tool `list`", set))
}

fn unsupported<T>(op: Operation) -> Result<T> {
    Err(OpenspecError::Unsupported(op).into())
}

#[async_trait]
impl OpenSpecClient for OpenSpecRemote {
    async fn register_conversation(&self, _: &RequestId, _: &str) -> Result<()> {
        unsupported(Operation::ConversationLinkRegister)
    }
    async fn get_conversation(&self, _: &RequestId) -> Result<Option<String>> {
        unsupported(Operation::ConversationLinkGet)
    }
    async fn change_status(
        &self,
        store: &str,
        requirement: &str,
    ) -> std::result::Result<ChangeStatus, OpenspecError> {
        self.status_of_change(store, requirement).await
    }
    async fn document_text(
        &self,
        store: &str,
        change: &str,
        artifact: &str,
    ) -> std::result::Result<String, OpenspecError> {
        let mut a = Args::new();
        a.insert("change".into(), change.into());
        a.insert("artifact".into(), artifact.into());
        let text = self.read_call_in(store, "show", a).await?;
        let bad = |detail| OpenspecError::BadAnswer {
            tool: "show",
            detail,
        };
        let doc = parse_artifact_show(&text).map_err(bad)?;
        // `parse_artifact_show` reads a missing `body` as empty; here a
        // document without one is an answer that cannot be read, not an
        // empty document.
        let has_body = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("body").map(|b| b.is_string()))
            .unwrap_or(false);
        if !has_body {
            return Err(bad(format!(
                "`show` answered without the item `body`: {}",
                head(&text)
            )));
        }
        Ok(doc.body)
    }
}

#[async_trait]
impl crate::boundary::RequirementClient for OpenSpecRemote {
    fn configured(&self) -> bool {
        true
    }
    async fn missing_tools(&self) -> std::result::Result<Vec<String>, OpenspecError> {
        self.requirement_missing().await
    }
    async fn list(
        &self,
        store: &str,
    ) -> std::result::Result<Vec<RequirementSummary>, OpenspecError> {
        self.list_requirements_in(store, None).await
    }
    async fn create(
        &self,
        store: &str,
        r: &NewRequirement,
    ) -> std::result::Result<String, OpenspecError> {
        self.create_requirement_in(store, r).await
    }
    async fn create_change_for_requirement(
        &self,
        store: &str,
        id: &str,
        name: &str,
        schema: Option<&str>,
    ) -> std::result::Result<String, OpenspecError> {
        self.create_change_in(
            store,
            &NewChange {
                name: name.into(),
                requirement: Some(id.into()),
                schema: schema.map(str::to_owned),
                ..Default::default()
            },
        )
        .await
    }
    async fn update(
        &self,
        store: &str,
        id: &str,
        u: &RequirementUpdate,
    ) -> std::result::Result<String, OpenspecError> {
        self.update_requirement_in(store, id, u).await
    }
    async fn show_requirements(
        &self,
        store: &str,
        change: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError> {
        self.show_requirements_in(store, change).await
    }
    async fn show_takes_id(&self) -> std::result::Result<bool, OpenspecError> {
        OpenSpecRemote::show_takes_id(self).await
    }
    async fn show_requirement_by_id(
        &self,
        store: &str,
        id: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError> {
        self.show_requirement_by_id_in(store, id).await
    }
}
