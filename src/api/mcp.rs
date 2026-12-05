//! MCP entry (`/mcp`, Streamable HTTP) for agents on the client side. Wraps the
//! same [`Service`] as GraphQL. Settings and the agent MCP config are
//! GraphQL-only (open-items 仮決め 5). Failures come back as tool errors whose
//! text is `{"error":{"code":..,"message":..}}`; the codes are the same as the
//! GraphQL `extensions.code`, lower-case.

use crate::error::CoreError;
use crate::model::{QuestionId, RequestId, Version};
use crate::service::{
    AnswerQuestion, DecideApproval, Decision, ListFilter, SaveDraft, Service, SortOrder,
};
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::schemars::{self, JsonSchema};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use rmcp::{tool, tool_handler, tool_router, ServerHandler};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub type McpService = StreamableHttpService<BinoneMcp, LocalSessionManager>;

/// Build the `/mcp` service (mount with `nest_service("/mcp", ..)`).
/// rmcp's own `Host` check is off: `/mcp` is guarded by the key (and the Origin
/// rule) in the router, and may be reached by any address or name. The
/// `[http] allowed_hosts` list applies to `POST /key` only.
pub fn service(svc: Arc<Service>) -> McpService {
    StreamableHttpService::new(
        move || Ok(BinoneMcp::new(svc.clone())),
        Default::default(),
        StreamableHttpServerConfig::default().disable_allowed_hosts(),
    )
}

#[derive(Clone)]
#[allow(dead_code)] // read by #[tool_handler]
pub struct BinoneMcp {
    svc: Arc<Service>,
    tool_router: ToolRouter<Self>,
}

impl BinoneMcp {
    pub fn new(svc: Arc<Service>) -> Self {
        Self {
            svc,
            tool_router: Self::tool_router(),
        }
    }
}

fn ok<T: Serialize>(v: &T) -> Result<String, String> {
    let mut v = serde_json::to_value(v).map_err(|e| err_text("internal", &e.to_string()))?;
    super::scrub_missing_body(&mut v);
    Ok(v.to_string())
}

fn err_text(code: &str, message: &str) -> String {
    serde_json::json!({ "error": { "code": code, "message": message } }).to_string()
}

fn fail(e: CoreError) -> String {
    let message = if e.kind() == crate::error::ErrorKind::Internal {
        "internal error".to_string()
    } else {
        e.to_string()
    };
    let code = serde_json::to_value(e.kind())
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "internal".into());
    let mut v = serde_json::json!({ "error": { "code": code, "message": message } });
    if let Some(serde_json::Value::Object(extras)) = e.extras() {
        for (k, x) in extras {
            v["error"][k] = x;
        }
    }
    v.to_string()
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SaveDraftArgs {
    /// Omit to create; with `version` to update.
    pub id: Option<String>,
    pub version: Option<i64>,
    /// Omit = unchanged (a request kept in openspec-mcp does not get it sent).
    pub title: Option<String>,
    /// Omit = unchanged. binone cannot read a saved body: send `body` only
    /// when it changed, or the one in openspec-mcp is replaced.
    pub body: Option<String>,
    /// For project, kind, tags, protocol and change too: omit = unchanged (a
    /// new draft starts empty); send an empty value to clear.
    pub project: Option<String>,
    pub kind: Option<String>,
    pub tags: Option<Vec<String>>,
    pub protocol: Option<String>,
    pub change: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IdVersionArgs {
    pub id: String,
    pub version: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SubmitNamedArgs {
    pub id: String,
    pub version: i64,
    pub change: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SubmitItemArgs {
    pub id: String,
    /// The version read with the request.
    pub version: i64,
    pub change: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SubmitManyArgs {
    pub items: Vec<SubmitItemArgs>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListArgs {
    pub project: Option<String>,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// updated_desc (default) | updated_asc | project_asc | project_desc
    pub order_by: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IdArgs {
    pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ArtifactArgs {
    pub request_id: String,
    pub artifact_ref: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DecideArgs {
    pub request_id: String,
    pub proposal_ref: String,
    pub proposal_version: i64,
    /// `approve` or `revise`
    pub decision: String,
    /// Required (non-blank) for `revise`.
    pub instruction: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnswerArgs {
    pub request_id: String,
    pub question_id: String,
    pub choice: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NotificationsArgs {
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ProjectArgs {
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConversationArgs {
    pub request_id: String,
    /// Omit to read the registered identifier.
    pub conversation_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RelayArgs {
    pub tool: String,
    #[serde(default)]
    pub arguments: serde_json::Value,
}

pub fn parse_order(s: Option<&str>) -> Result<SortOrder, CoreError> {
    match s.map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("updated_desc") => Ok(SortOrder::UpdatedDesc),
        Some("updated_asc") => Ok(SortOrder::UpdatedAsc),
        Some("project_asc") => Ok(SortOrder::ProjectAsc),
        Some("project_desc") => Ok(SortOrder::ProjectDesc),
        Some(o) => Err(CoreError::InvalidInput(format!("unknown order_by: {o}"))),
    }
}

#[tool_router]
impl BinoneMcp {
    #[tool(
        description = "Version of the server and where the content of a request is kept: {version, content_backend: requirement, content_supported, content_missing_tools, content_detail}. `requirement` with content_supported false means openspec-mcp lacks tools or no openspec-mcp endpoint is set: saving fails."
    )]
    async fn server_info(&self) -> Result<String, String> {
        let c = self.svc.content_info().await;
        ok(&serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "content_backend": c.backend.as_str(),
            "content_supported": c.supported,
            "content_missing_tools": c.missing_tools,
            "content_detail": c.detail,
        }))
    }

    #[tool(
        description = "Save a new or edited draft request. Updating needs id and the version read; a stale version is a conflict."
    )]
    async fn save_draft(&self, Parameters(a): Parameters<SaveDraftArgs>) -> Result<String, String> {
        let r = self
            .svc
            .save_draft_routed(SaveDraft {
                id: a.id.map(RequestId::new),
                base_version: a.version.map(Version),
                title_unchanged: a.title.is_none(),
                body_unchanged: a.body.is_none(),
                project_unchanged: a.project.is_none(),
                kind_unchanged: a.kind.is_none(),
                tags_unchanged: a.tags.is_none(),
                protocol_unchanged: a.protocol.is_none(),
                change_unchanged: a.change.is_none(),
                title: a.title.unwrap_or_default(),
                project: a.project.unwrap_or_default(),
                kind: a.kind.unwrap_or_default(),
                tags: a.tags.unwrap_or_default(),
                protocol: a.protocol,
                change_ref: a.change,
                body: a.body.unwrap_or_default(),
            })
            .await
            .map_err(fail)?;
        ok(&self.svc.as_read(r).await.0)
    }

    #[tool(
        description = "Register a draft as a todo (draft -> todo). Needs the id and the version read."
    )]
    async fn submit_request(
        &self,
        Parameters(a): Parameters<SubmitNamedArgs>,
    ) -> Result<String, String> {
        let r = self
            .svc
            .submit_request_named(
                &RequestId::new(a.id),
                Version(a.version),
                a.change.as_deref(),
            )
            .await
            .map_err(fail)?;
        ok(&self.svc.as_read(r).await.0)
    }

    #[tool(
        description = "Dry run of submit_request: can this draft become a todo now? Changes nothing. Returns {id, ok, code, missing, message}; code is null | not_found | not_draft | version_conflict | incomplete."
    )]
    async fn check_submit_request(
        &self,
        Parameters(a): Parameters<IdVersionArgs>,
    ) -> Result<String, String> {
        ok(&self
            .svc
            .check_submit_routed(&RequestId::new(a.id), Version(a.version))
            .await
            .map_err(fail)?)
    }

    #[tool(
        description = "Turn several drafts into todos all together or not at all (one transaction). If any item is refused nothing changes; the result {ok, results, requests} says why per item. Empty items or a repeated id is invalid_input."
    )]
    async fn submit_requests(
        &self,
        Parameters(a): Parameters<SubmitManyArgs>,
    ) -> Result<String, String> {
        let changes = a
            .items
            .iter()
            .filter_map(|i| i.change.as_ref().map(|c| (i.id.clone(), c.clone())))
            .collect();
        let items: Vec<_> = a
            .items
            .into_iter()
            .map(|i| (RequestId::new(i.id), Version(i.version)))
            .collect();
        let b = self
            .svc
            .submit_requests_named(&items, &changes)
            .await
            .map_err(fail)?;
        ok(&self.svc.as_read_batch(b).await.0)
    }

    #[tool(
        description = "List requests (real lane, current step, updated time). kinds and tags are OR within, AND between fields."
    )]
    async fn list_requests(&self, Parameters(a): Parameters<ListArgs>) -> Result<String, String> {
        let filter = ListFilter {
            project: a.project,
            kinds: a.kinds,
            tags: a.tags,
            sort: parse_order(a.order_by.as_deref()).map_err(fail)?,
        };
        ok(&self.svc.list_requests_routed(&filter).await.map_err(fail)?)
    }

    #[tool(
        description = "List requests with their lane, change and version only (id, title, lane, change, version, updated_ms): one list per store, no show, no project, kind or tags. A store that cannot be listed fails the whole call."
    )]
    async fn list_request_lanes(&self) -> Result<String, String> {
        ok(&self.svc.list_request_lanes().await.map_err(fail)?)
    }

    #[tool(
        description = "One request with steps, waits, history, the information sources that could not be read (missing_sources; never read as empty), and artifacts: the artifacts of the request's change as openspec-mcp's status reports them (only the proposal), each with name, status (openspec-mcp's word as it is), present (status said done: the file is there; not completion, not approval) and approval (state approved with approved_at YYYY-MM-DD, or state none). When that cannot be read, artifacts is empty and missing_sources has a row with item artifact and artifact naming it."
    )]
    async fn get_request(&self, Parameters(a): Parameters<IdArgs>) -> Result<String, String> {
        ok(&self
            .svc
            .request_detail(&RequestId::new(a.id))
            .await
            .map_err(fail)?)
    }

    #[tool(
        description = "The content of the proposal of a request's change: {artifact_ref, content}, content being the document after its frontmatter block (the whole document when the opening `---` is never closed). No approval, no version. Any artifact_ref but `proposal` is an input error; a request with no change is not_found."
    )]
    async fn get_artifact(
        &self,
        Parameters(a): Parameters<ArtifactArgs>,
    ) -> Result<String, String> {
        ok(&self
            .svc
            .get_artifact(&RequestId::new(a.request_id), &a.artifact_ref)
            .await
            .map_err(fail)?)
    }

    #[tool(
        description = "Approve or request revision of a proposal version the request waits for. An old version is a conflict."
    )]
    async fn decide_approval(
        &self,
        Parameters(a): Parameters<DecideArgs>,
    ) -> Result<String, String> {
        let decision = match a.decision.as_str() {
            "approve" => Decision::Approve,
            "revise" => Decision::Revise {
                instruction: a.instruction.unwrap_or_default(),
            },
            other => {
                return Err(fail(CoreError::InvalidInput(format!(
                    "decision must be approve or revise, got {other}"
                ))))
            }
        };
        let waits = self
            .svc
            .decide_approval(DecideApproval {
                request_id: RequestId::new(a.request_id),
                proposal_ref: a.proposal_ref,
                proposal_version: a.proposal_version,
                decision,
            })
            .map_err(fail)?;
        ok(&waits)
    }

    #[tool(
        description = "Answer an unanswered question with one of its choices; the answer goes back to the session that asked."
    )]
    async fn answer_question(
        &self,
        Parameters(a): Parameters<AnswerArgs>,
    ) -> Result<String, String> {
        self.svc
            .answer_question(AnswerQuestion {
                request_id: RequestId::new(a.request_id),
                question_id: QuestionId::new(a.question_id),
                choice: a.choice,
            })
            .await
            .map_err(fail)?;
        ok(&serde_json::json!({ "answered": true }))
    }

    #[tool(description = "List notifications (newest first).")]
    async fn list_notifications(
        &self,
        Parameters(a): Parameters<NotificationsArgs>,
    ) -> Result<String, String> {
        ok(&self.svc.list_notifications(a.limit).map_err(fail)?)
    }

    #[tool(
        description = "Register a project. The session that receives work is named like the project."
    )]
    async fn create_project(
        &self,
        Parameters(a): Parameters<ProjectArgs>,
    ) -> Result<String, String> {
        let name = self.svc.create_project(&a.name).map_err(fail)?;
        ok(&serde_json::json!({ "name": name }))
    }

    #[tool(description = "List projects.")]
    async fn list_projects(&self) -> Result<String, String> {
        ok(&self.svc.list_projects().map_err(fail)?)
    }

    #[tool(
        description = "Register (with conversation_id) or read the request <-> conversation identifier link."
    )]
    async fn conversation_link(
        &self,
        Parameters(a): Parameters<ConversationArgs>,
    ) -> Result<String, String> {
        let id = RequestId::new(a.request_id);
        match a.conversation_id {
            Some(c) => {
                self.svc
                    .register_conversation(&id, &c)
                    .await
                    .map_err(fail)?;
                ok(&serde_json::json!({ "registered": true }))
            }
            None => ok(&serde_json::json!({
                "conversation_id": self.svc.get_conversation(&id).await.map_err(fail)?
            })),
        }
    }

    #[tool(description = "Relay a call to a tool of the bantou memory MCP.")]
    async fn relay_memory(&self, Parameters(a): Parameters<RelayArgs>) -> Result<String, String> {
        ok(&self
            .svc
            .relay_memory(&a.tool, a.arguments)
            .await
            .map_err(fail)?)
    }
}

#[tool_handler]
impl ServerHandler for BinoneMcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}
