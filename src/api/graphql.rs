//! GraphQL schema over [`Service`]: `serverInfo`, draft save / submit (todo) /
//! list / detail. Lanes are plain strings. Errors carry `extensions.code`:
//! INVALID_INPUT, NOT_FOUND, CONFLICT, EXTERNAL_UNAVAILABLE,
//! EXTERNAL_OUTCOME_UNKNOWN, INTERNAL.

use crate::error::{CoreError, ErrorKind};
use crate::model::{Request, RequestId, Version};
use crate::service::{ListFilter, RequestSummary, SaveDraft, Service, SortOrder};
use async_graphql::{
    Context, EmptySubscription, ErrorExtensions, InputObject, Object, Result, Schema, SimpleObject,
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
    async_graphql::Error::new(msg).extend_with(|_, ext| ext.set("code", code))
}

fn svc<'a>(ctx: &Context<'a>) -> Result<&'a Arc<Service>> {
    ctx.data::<Arc<Service>>()
}

#[derive(SimpleObject)]
pub struct ServerInfo {
    pub version: String,
}

#[derive(SimpleObject)]
pub struct GqlRequest {
    pub id: String,
    /// Optimistic-lock version; send it back when updating or submitting.
    pub version: i64,
    pub title: String,
    pub body: String,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub protocol: Option<String>,
    pub change: Option<String>,
    pub lane: String,
    pub created_ms: i64,
    pub updated_ms: i64,
}

impl From<Request> for GqlRequest {
    fn from(r: Request) -> Self {
        Self {
            id: r.id.as_str().to_string(),
            version: r.version.0,
            title: r.title,
            body: r.body,
            project: r.project,
            kind: r.kind,
            tags: r.tags,
            protocol: r.protocol,
            change: r.change_ref,
            lane: r.lane.0,
            created_ms: r.created_ms,
            updated_ms: r.updated_ms,
        }
    }
}

#[derive(SimpleObject)]
pub struct GqlSummary {
    pub id: String,
    pub title: String,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
    /// The real lane (folding of hidden lanes is the client's job).
    pub lane: String,
    pub current_step: Option<String>,
    pub updated_ms: i64,
}

impl From<RequestSummary> for GqlSummary {
    fn from(r: RequestSummary) -> Self {
        Self {
            id: r.id.as_str().to_string(),
            title: r.title,
            project: r.project,
            kind: r.kind,
            tags: r.tags,
            lane: r.lane.0,
            current_step: r.current_step,
            updated_ms: r.updated_ms,
        }
    }
}

#[derive(InputObject)]
pub struct SaveDraftInput {
    /// Omit to create; set together with `version` to update.
    pub id: Option<String>,
    pub version: Option<i64>,
    #[graphql(default)]
    pub title: String,
    #[graphql(default)]
    pub body: String,
    #[graphql(default)]
    pub project: String,
    #[graphql(default)]
    pub kind: String,
    #[graphql(default)]
    pub tags: Vec<String>,
    pub protocol: Option<String>,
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
    async fn server_info(&self) -> ServerInfo {
        ServerInfo {
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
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
            .list_requests(&filter)
            .map_err(gql_err)?
            .into_iter()
            .map(Into::into)
            .collect())
    }

    /// One request. Information from unreachable sources is omitted, not
    /// reported as empty.
    async fn request(&self, ctx: &Context<'_>, id: String) -> Result<GqlRequest> {
        let d = svc(ctx)?
            .get_request(&RequestId::new(id))
            .await
            .map_err(gql_err)?;
        Ok(d.request.into())
    }
}

pub struct Mutation;

#[Object]
impl Mutation {
    async fn save_draft(&self, ctx: &Context<'_>, input: SaveDraftInput) -> Result<GqlRequest> {
        svc(ctx)?
            .save_draft(SaveDraft {
                id: input.id.map(RequestId::new),
                base_version: input.version.map(Version),
                title: input.title,
                project: input.project,
                kind: input.kind,
                tags: input.tags,
                protocol: input.protocol,
                change_ref: input.change,
                body: input.body,
            })
            .map(Into::into)
            .map_err(gql_err)
    }

    /// draft -> todo.
    async fn submit_request(
        &self,
        ctx: &Context<'_>,
        id: String,
        version: i64,
    ) -> Result<GqlRequest> {
        svc(ctx)?
            .submit_request(&RequestId::new(id), Version(version))
            .map(Into::into)
            .map_err(gql_err)
    }
}
