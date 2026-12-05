//! GraphQL schema over [`Service`]: `serverInfo`, draft save / submit (todo) /
//! list / detail. Lanes are plain strings. Errors carry `extensions.code`:
//! INVALID_INPUT, NOT_FOUND, CONFLICT, EXTERNAL_UNAVAILABLE,
//! EXTERNAL_OUTCOME_UNKNOWN, INTERNAL.

use crate::boundary::Artifact;
use crate::error::{CoreError, ErrorKind};
use crate::model::{Notification, Wait};
use crate::model::{QuestionId, Request, RequestId, Version};
use crate::service::{
    AgentMcpConfig, AnswerQuestion, DecideApproval, ListFilter, RequestLane, RequestSummary,
    SaveDraft, Service, SettingsView, SortOrder, SubmitBatch, SubmitCheck,
};
use async_graphql::{
    Context, EmptySubscription, ErrorExtensions, InputObject, Json, Object, Result, Schema,
    SimpleObject,
};
use std::sync::Arc;

pub type BinoneSchema = Schema<Query, Mutation, EmptySubscription>;

pub fn build_schema(service: Arc<Service>) -> BinoneSchema {
    Schema::build(Query, Mutation, EmptySubscription)
        .data(service)
        .finish()
}

fn gql_err(e: CoreError) -> async_graphql::Error {
    let code = match e.kind() {
        ErrorKind::InvalidInput => "INVALID_INPUT",
        ErrorKind::NotFound => "NOT_FOUND",
        ErrorKind::Conflict => "CONFLICT",
        ErrorKind::ExternalUnavailable => "EXTERNAL_UNAVAILABLE",
        ErrorKind::ExternalOutcomeUnknown => "EXTERNAL_OUTCOME_UNKNOWN",
        ErrorKind::Internal => "INTERNAL",
    };
    // Internal details stay out of the response.
    let msg = if e.kind() == ErrorKind::Internal {
        "internal error".to_string()
    } else {
        e.to_string()
    };
    async_graphql::Error::new(msg).extend_with(|_, ext| {
        ext.set("code", code);
        if let Some(serde_json::Value::Object(extras)) = e.extras() {
            for (k, v) in extras {
                if let Ok(v) = async_graphql::Value::from_json(v) {
                    ext.set(k, v);
                }
            }
        }
    })
}

fn svc<'a>(ctx: &Context<'a>) -> Result<&'a Arc<Service>> {
    ctx.data::<Arc<Service>>()
}

#[derive(SimpleObject)]
pub struct ServerInfo {
    pub version: String,
    /// Where the content of a request (title, body, state, change) is kept:
    /// always `requirement` (requirement documents of openspec-mcp). When no
    /// openspec-mcp endpoint is set, `contentSupported` is false and saving
    /// fails.
    pub content_backend: String,
    /// `false` when `contentBackend` is `requirement` but openspec-mcp cannot
    /// be used for it (it lacks tools, or it could not be asked: see
    /// `contentDetail`). Saving then fails.
    pub content_supported: bool,
    /// Tools / inputs openspec-mcp lacks (empty when supported).
    pub content_missing_tools: Vec<String>,
    /// Why openspec-mcp could not be asked, if so.
    pub content_detail: Option<String>,
}

#[derive(SimpleObject)]
pub struct GqlRequest {
    pub id: String,
    /// Optimistic-lock version; send it back when updating or submitting.
    pub version: i64,
    /// A request kept in openspec-mcp: read from it, empty when that failed
    /// (see `requestDetail.missing_sources`). Only `request` reads it; the
    /// answer of a save carries what was sent.
    pub title: String,
    /// null when the body cannot be read (`bodyMissing`): never an empty body.
    pub body: Option<String>,
    /// true = the body lives in openspec-mcp and cannot be read; do not show
    /// an empty body and do not send an empty one back.
    pub body_missing: bool,
    /// Why the body could not be read, when `bodyMissing` is true and the
    /// answer is that of `request`; null otherwise. One of `change_not_set` (the
    /// requirement has no change, so openspec-mcp cannot be asked for the
    /// body), `show_unsupported` (openspec-mcp offers no `show`), `not_found`
    /// (`show` did not return it), `unavailable` (openspec-mcp did not answer).
    /// The same value is `requestDetail.missing_sources[].reason` of the entry
    /// whose `item` is `body`.
    pub body_missing_reason: Option<String>,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub protocol: Option<String>,
    /// Name of the change; null = not written yet.
    pub change: Option<String>,
    pub lane: String,
    pub updated_ms: i64,
}

impl From<Request> for GqlRequest {
    fn from(r: Request) -> Self {
        Self {
            id: r.id.as_str().to_string(),
            version: r.version.0,
            title: r.title,
            body: if r.body_missing { None } else { Some(r.body) },
            body_missing: r.body_missing,
            body_missing_reason: None,
            project: r.project,
            kind: r.kind,
            tags: r.tags,
            protocol: r.protocol,
            change: r.change_ref,
            lane: r.lane.0,
            updated_ms: r.updated_ms,
        }
    }
}

fn gql_read(r: Request, reason: Option<String>) -> GqlRequest {
    let mut g: GqlRequest = r.into();
    g.body_missing_reason = reason;
    g
}

#[derive(SimpleObject)]
pub struct GqlSummary {
    pub id: String,
    /// Optimistic-lock version at read time; send it back to `submitRequest(s)`.
    pub version: i64,
    pub title: String,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
    /// The real lane (folding of hidden lanes is the client's job).
    pub lane: String,
    pub current_step: Option<String>,
    pub updated_ms: i64,
    /// Name of the change of the request; null = not written yet.
    pub change: Option<String>,
}

impl From<RequestSummary> for GqlSummary {
    fn from(r: RequestSummary) -> Self {
        Self {
            id: r.id.as_str().to_string(),
            version: r.version.0,
            title: r.title,
            project: r.project,
            kind: r.kind,
            tags: r.tags,
            lane: r.lane.0,
            current_step: r.current_step,
            updated_ms: r.updated_ms,
            change: r.change,
        }
    }
}

/// A request of the list that has no managed field.
#[derive(SimpleObject)]
pub struct GqlLane {
    pub id: String,
    pub project: String,
    /// The update time of the requirement.
    pub version: i64,
    pub title: String,
    /// The lane read from the state of the requirement.
    pub lane: String,
    pub updated_ms: i64,
    /// Name of the change of the request; null = not written yet.
    pub change: Option<String>,
}

impl From<RequestLane> for GqlLane {
    fn from(r: RequestLane) -> Self {
        Self {
            id: r.id.as_str().to_string(),
            project: r.project,
            version: r.version.0,
            title: r.title,
            lane: r.lane.0,
            updated_ms: r.updated_ms,
            change: r.change,
        }
    }
}

#[derive(InputObject)]
pub struct SaveDraftInput {
    /// Omit to create; set together with `version` to update.
    pub id: Option<String>,
    pub version: Option<i64>,
    /// Omit = unchanged (a request kept in openspec-mcp does not get it sent;
    /// a blank title is never sent there).
    pub title: Option<String>,
    /// Omit = unchanged. binone cannot read a saved body: send `body` only
    /// when it changed, or the one in openspec-mcp is replaced.
    pub body: Option<String>,
    /// For project, kind, tags, protocol and change too: omit = unchanged
    /// (a new draft starts empty); send an empty value to clear.
    pub project: Option<String>,
    pub kind: Option<String>,
    pub tags: Option<Vec<String>>,
    pub protocol: Option<String>,
    pub change: Option<String>,
}

/// Verdict "may this draft become a todo now?" for one request.
#[derive(SimpleObject)]
pub struct GqlSubmitCheck {
    pub id: String,
    pub ok: bool,
    /// null when `ok`; else `not_found` | `not_draft` | `version_conflict` | `incomplete`;
    /// in a failed batch of requirements also `content_update_failed` |
    /// `rolled_back` | `rollback_failed` | `not_attempted`.
    pub code: Option<String>,
    /// Names of missing fields (`title`, `project`, `protocol`) when `code` is `incomplete`.
    pub missing: Vec<String>,
    /// Human-readable sentence; empty when `ok`.
    pub message: String,
}

impl From<SubmitCheck> for GqlSubmitCheck {
    fn from(c: SubmitCheck) -> Self {
        Self {
            id: c.id,
            ok: c.ok,
            code: c.code.map(|c| c.as_str().to_string()),
            missing: c.missing,
            message: c.message,
        }
    }
}

/// Outcome of `submitRequests`: refusal is data, not a GraphQL error.
#[derive(SimpleObject)]
pub struct GqlSubmitBatch {
    /// true = every request became a todo; false = nothing changed.
    pub ok: bool,
    /// One entry per input item, in input order.
    pub results: Vec<GqlSubmitCheck>,
    /// New state of the requests (input order) when `ok`; empty otherwise.
    pub requests: Vec<GqlRequest>,
    /// Ids that openspec-mcp has as `open` but could not be returned to draft
    /// after a failed batch (binone has them as drafts). Normally empty.
    pub unreverted: Vec<String>,
}

impl From<SubmitBatch> for GqlSubmitBatch {
    fn from(b: SubmitBatch) -> Self {
        Self {
            ok: b.ok,
            results: b.results.into_iter().map(Into::into).collect(),
            requests: b.requests.into_iter().map(Into::into).collect(),
            unreverted: b.unreverted,
        }
    }
}

#[derive(InputObject)]
pub struct SubmitItemInput {
    pub id: String,
    /// The version read with the request.
    pub version: i64,
    pub change: Option<String>,
}

#[derive(InputObject, Default)]
pub struct RequestFilter {
    pub project: Option<String>,
    /// OR within the list.
    pub kinds: Option<Vec<String>>,
    /// OR within the list.
    pub tags: Option<Vec<String>>,
    /// UPDATED_DESC (default), UPDATED_ASC, PROJECT_ASC, PROJECT_DESC.
    pub order_by: Option<String>,
}

fn parse_order(s: Option<&str>) -> Result<SortOrder> {
    match s.map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("updated_desc") => Ok(SortOrder::UpdatedDesc),
        Some("updated_asc") => Ok(SortOrder::UpdatedAsc),
        Some("project_asc") => Ok(SortOrder::ProjectAsc),
        Some("project_desc") => Ok(SortOrder::ProjectDesc),
        Some(o) => Err(gql_err(CoreError::InvalidInput(format!(
            "unknown orderBy: {o}"
        )))),
    }
}

pub struct Query;

#[Object]
impl Query {
    async fn server_info(&self, ctx: &Context<'_>) -> Result<ServerInfo> {
        let c = svc(ctx)?.content_info().await;
        Ok(ServerInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
            content_backend: c.backend.as_str().to_string(),
            content_supported: c.supported,
            content_missing_tools: c.missing_tools,
            content_detail: c.detail,
        })
    }

    /// Requests for the list view. Real lane, current step, updated time.
    async fn requests(
        &self,
        ctx: &Context<'_>,
        filter: Option<RequestFilter>,
    ) -> Result<Vec<GqlSummary>> {
        let f = filter.unwrap_or_default();
        let filter = ListFilter {
            project: f.project,
            kinds: f.kinds.unwrap_or_default(),
            tags: f.tags.unwrap_or_default(),
            sort: parse_order(f.order_by.as_deref())?,
        };
        Ok(svc(ctx)?
            .list_requests_routed(&filter)
            .await
            .map_err(gql_err)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// Requests with their lane, change and version only: one `list` per
    /// store, no `show`, no project, kind or tags. Fails whole when a store
    /// cannot be listed.
    async fn request_lanes(&self, ctx: &Context<'_>) -> Result<Vec<GqlLane>> {
        Ok(svc(ctx)?
            .list_request_lanes()
            .await
            .map_err(gql_err)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// Dry run of `submitRequest`: can this draft become a todo now? Changes
    /// nothing. A refusal is returned as data (`ok: false`, `code`, `missing`).
    async fn check_submit_request(
        &self,
        ctx: &Context<'_>,
        id: String,
        version: i64,
    ) -> Result<GqlSubmitCheck> {
        svc(ctx)?
            .check_submit_routed(&RequestId::new(id), Version(version))
            .await
            .map(Into::into)
            .map_err(gql_err)
    }

    /// One request. Information from unreachable sources is omitted, not
    /// reported as empty.
    async fn request(&self, ctx: &Context<'_>, id: String) -> Result<GqlRequest> {
        let s = svc(ctx)?;
        s.ensure_connected().map_err(gql_err)?;
        let (r, reason) = s
            .read_requirement(&RequestId::new(id))
            .await
            .map_err(gql_err)?;
        Ok(gql_read(r, reason.map(|r| r.as_str().to_string())))
    }

    /// Full detail as JSON: steps, waits, intakes, allowed operations, merged
    /// history, `missing_sources` (information that could not be read), and
    /// `artifacts`: the artifacts of the request's change as openspec-mcp's
    /// `status` reports them (only the proposal), each with `name`, `status`
    /// (openspec-mcp's word as it is), `present` (`status` said `done`: the
    /// file is there; not completion, not approval) and `approval` (`state`
    /// `approved` with `approved_at` `YYYY-MM-DD`, or `state` `none`). When
    /// that cannot be read, `artifacts` is empty and `missing_sources` has a
    /// row with `item` `artifact` and `artifact` naming it.
    async fn request_detail(
        &self,
        ctx: &Context<'_>,
        id: String,
    ) -> Result<Json<serde_json::Value>> {
        let d = svc(ctx)?
            .request_detail(&RequestId::new(id))
            .await
            .map_err(gql_err)?;
        let mut v = serde_json::to_value(d)
            .map_err(|e| gql_err(CoreError::Internal(format!("serialization: {e}"))))?;
        super::scrub_missing_body(&mut v);
        Ok(Json(v))
    }

    /// The content of the proposal of the request's change: `{artifactRef,
    /// content}`, content being the document after its frontmatter block (the
    /// whole document when the opening `---` is never closed). No approval, no
    /// version. Any `artifactRef` but `proposal` is an input error; a request
    /// with no change is not found. Unreadable = an error, not empty.
    async fn artifact(
        &self,
        ctx: &Context<'_>,
        request_id: String,
        artifact_ref: String,
    ) -> Result<Json<Artifact>> {
        svc(ctx)?
            .get_artifact(&RequestId::new(request_id), &artifact_ref)
            .await
            .map(Json)
            .map_err(gql_err)
    }

    async fn conversation(&self, ctx: &Context<'_>, request_id: String) -> Result<Option<String>> {
        svc(ctx)?
            .get_conversation(&RequestId::new(request_id))
            .await
            .map_err(gql_err)
    }

    async fn notifications(
        &self,
        ctx: &Context<'_>,
        limit: Option<u32>,
    ) -> Result<Json<Vec<Notification>>> {
        svc(ctx)?
            .list_notifications(limit)
            .map(Json)
            .map_err(gql_err)
    }

    async fn projects(&self, ctx: &Context<'_>) -> Result<Vec<String>> {
        svc(ctx)?.list_projects().map_err(gql_err)
    }

    /// Server settings plus the read-only values that come from the config file.
    async fn settings(&self, ctx: &Context<'_>) -> Result<Json<SettingsView>> {
        svc(ctx)?.get_settings().map(Json).map_err(gql_err)
    }

    /// How the agent on the client side connects to `/mcp`.
    async fn agent_mcp_config(&self, ctx: &Context<'_>) -> Result<Json<AgentMcpConfig>> {
        Ok(Json(svc(ctx)?.get_agent_mcp_config()))
    }
}

pub struct Mutation;

#[Object]
impl Mutation {
    async fn save_draft(&self, ctx: &Context<'_>, input: SaveDraftInput) -> Result<GqlRequest> {
        let s = svc(ctx)?;
        let r = s
            .save_draft_routed(SaveDraft {
                id: input.id.map(RequestId::new),
                base_version: input.version.map(Version),
                title_unchanged: input.title.is_none(),
                body_unchanged: input.body.is_none(),
                project_unchanged: input.project.is_none(),
                kind_unchanged: input.kind.is_none(),
                tags_unchanged: input.tags.is_none(),
                protocol_unchanged: input.protocol.is_none(),
                change_unchanged: input.change.is_none(),
                title: input.title.unwrap_or_default(),
                project: input.project.unwrap_or_default(),
                kind: input.kind.unwrap_or_default(),
                tags: input.tags.unwrap_or_default(),
                protocol: input.protocol,
                change_ref: input.change,
                body: input.body.unwrap_or_default(),
            })
            .await
            .map_err(gql_err)?;
        let (r, reason) = s.as_read(r).await;
        Ok(gql_read(r, reason))
    }

    /// draft -> todo.
    async fn submit_request(
        &self,
        ctx: &Context<'_>,
        id: String,
        version: i64,
        change: Option<String>,
    ) -> Result<GqlRequest> {
        let s = svc(ctx)?;
        let r = s
            .submit_request_named(&RequestId::new(id), Version(version), change.as_deref())
            .await
            .map_err(gql_err)?;
        let (r, reason) = s.as_read(r).await;
        Ok(gql_read(r, reason))
    }

    /// Turn several drafts into todos all together or not at all (one
    /// transaction). If any item is refused nothing changes and `results`
    /// tells why per item. Empty list / repeated id = INVALID_INPUT.
    async fn submit_requests(
        &self,
        ctx: &Context<'_>,
        items: Vec<SubmitItemInput>,
    ) -> Result<GqlSubmitBatch> {
        let changes = items
            .iter()
            .filter_map(|i| i.change.as_ref().map(|c| (i.id.clone(), c.clone())))
            .collect();
        let items: Vec<_> = items
            .into_iter()
            .map(|i| (RequestId::new(i.id), Version(i.version)))
            .collect();
        let s = svc(ctx)?;
        let b = s
            .submit_requests_named(&items, &changes)
            .await
            .map_err(gql_err)?;
        let (b, reasons) = s.as_read_batch(b).await;
        let mut g: GqlSubmitBatch = b.into();
        for (r, reason) in g.requests.iter_mut().zip(reasons) {
            r.body_missing_reason = reason;
        }
        Ok(g)
    }

    /// Approve (`{"type":"approve"}`) or request revision
    /// (`{"type":"revise","instruction":"..."}`) of the proposal version the
    /// request waits for. A decision on an old version is a conflict.
    async fn decide_approval(
        &self,
        ctx: &Context<'_>,
        request_id: String,
        proposal_ref: String,
        proposal_version: i64,
        decision: Json<crate::service::Decision>,
    ) -> Result<Json<Vec<Wait>>> {
        svc(ctx)?
            .decide_approval(DecideApproval {
                request_id: RequestId::new(request_id),
                proposal_ref,
                proposal_version,
                decision: decision.0,
            })
            .map(Json)
            .map_err(gql_err)
    }

    /// Answer a question with one of its choices.
    async fn answer_question(
        &self,
        ctx: &Context<'_>,
        request_id: String,
        question_id: String,
        choice: String,
    ) -> Result<bool> {
        svc(ctx)?
            .answer_question(AnswerQuestion {
                request_id: RequestId::new(request_id),
                question_id: QuestionId::new(question_id),
                choice,
            })
            .await
            .map_err(gql_err)?;
        Ok(true)
    }

    async fn create_project(&self, ctx: &Context<'_>, name: String) -> Result<String> {
        svc(ctx)?.create_project(&name).map_err(gql_err)
    }

    /// Replace the editable settings (`lanes`, `kinds`, `scheduler_interval_secs`,
    /// `bantou_endpoint`, `memory_endpoint`). The key IP ranges and allowed
    /// origins come from the config file and are not editable here.
    async fn update_settings(
        &self,
        ctx: &Context<'_>,
        settings: Json<crate::service::Settings>,
    ) -> Result<Json<SettingsView>> {
        svc(ctx)?
            .update_settings(settings.0)
            .map(Json)
            .map_err(gql_err)
    }

    async fn register_conversation(
        &self,
        ctx: &Context<'_>,
        request_id: String,
        conversation_id: String,
    ) -> Result<bool> {
        svc(ctx)?
            .register_conversation(&RequestId::new(request_id), &conversation_id)
            .await
            .map_err(gql_err)?;
        Ok(true)
    }
}
