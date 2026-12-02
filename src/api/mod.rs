//! HTTP entry points: key issuance (`POST /key`), GraphQL (`POST /graphql`) and
//! MCP (`/mcp`).
//!
//! `POST /key` has no key to protect it, so it is limited to the configured
//! source IP ranges (`[keys] allowed_ranges`) and to the `[http] allowed_hosts`
//! `Host` values (DNS-rebinding guard). `/graphql` and `/mcp` are protected by
//! the key alone: with a valid Bearer key they are served whatever the source
//! address and `Host` header are; without one they answer 401.
//!
//! Requests without an `Origin` header are accepted (the desktop client calls
//! from its native side). When an `Origin` is present it must be one of the
//! configured `http.allowed_origins` (403 otherwise), for `/graphql` and `/mcp`.
//! Keys are never logged or placed in error bodies.

pub mod graphql;
pub mod mcp;

use crate::keys::ApiKey;
use crate::service::Service;
use async_graphql_axum::{GraphQLRequest, GraphQLResponse};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use graphql::BinoneSchema;
use std::net::SocketAddr;
use std::sync::Arc;

#[derive(Clone)]
pub struct ApiState {
    pub service: Arc<Service>,
    pub schema: BinoneSchema,
}

/// Build the router. Serve it with
/// `router.into_make_service_with_connect_info::<SocketAddr>()` so that the
/// socket peer address is available to `POST /key`.
pub fn router(service: Arc<Service>) -> Router {
    let state = ApiState {
        schema: graphql::build_schema(service.clone()),
        service,
    };
    let authed = Router::new()
        .route("/graphql", post(graphql_handler))
        .nest_service("/mcp", mcp::service(state.service.clone()))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_key));
    Router::new()
        .route("/key", post(issue_key))
        .merge(authed)
        .with_state(state)
}

async fn issue_key(
    State(s): State<ApiState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    // DNS-rebinding guard: only here, where no key is needed. A request with
    // no Host header at all (not a browser) is not refused on that ground.
    if let Some(host) = headers.get(header::HOST) {
        if !host
            .to_str()
            .map(|h| s.service.config().host_allowed(h))
            .unwrap_or(false)
        {
            return forbidden("この Host では鍵を発行できません（[http] allowed_hosts の範囲外）");
        }
    }
    // Socket peer only; never X-Forwarded-For.
    match s.service.issue_key(peer.ip()) {
        Ok(Some(key)) => Json(serde_json::json!({ "key": key.expose() })).into_response(),
        Ok(None) => forbidden(
            "この接続元 IP アドレスには鍵を発行できません（[keys] allowed_ranges の範囲外）",
        ),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn forbidden(reason: &'static str) -> Response {
    (
        StatusCode::FORBIDDEN,
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        reason,
    )
        .into_response()
}

async fn require_key(State(s): State<ApiState>, req: Request, next: Next) -> Response {
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let ok = origin
            .to_str()
            .map(|o| s.service.config().origin_allowed(o))
            .unwrap_or(false);
        if !ok {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let presented = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(ApiKey::from_presented);
    match presented.map(|k| s.service.verify_key(&k)) {
        Some(Ok(true)) => next.run(req).await,
        Some(Err(_)) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        _ => (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response(),
    }
}

async fn graphql_handler(State(s): State<ApiState>, req: GraphQLRequest) -> GraphQLResponse {
    s.schema.execute(req.into_inner()).await.into()
}

/// A request whose body cannot be read (`body_missing: true`) carries
/// `"body": null` in JSON: absent, never an empty body. Applied to every JSON
/// the entry points hand out that may contain a request.
pub fn scrub_missing_body(v: &mut serde_json::Value) {
    scrub_undrawn_request(v);
    scrub_body(v);
}

/// A request detail whose `lane` is null (the request could not be drawn)
/// carries its request's title, change, version, lane, project, kind, tags
/// and protocol as null: absent, never empty values or values binone kept
/// (D4).
fn scrub_undrawn_request(v: &mut serde_json::Value) {
    let serde_json::Value::Object(o) = v else {
        return;
    };
    if o.get("lane") != Some(&serde_json::Value::Null) {
        return;
    }
    if let Some(serde_json::Value::Object(r)) = o.get_mut("request") {
        for k in [
            "title",
            "change_ref",
            "version",
            "lane",
            "project",
            "kind",
            "tags",
            "protocol",
        ] {
            r.insert(k.into(), serde_json::Value::Null);
        }
    }
}

fn scrub_body(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(o) => {
            if o.get("body_missing") == Some(&serde_json::Value::Bool(true)) {
                o.insert("body".into(), serde_json::Value::Null);
            }
            o.values_mut().for_each(scrub_body);
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(scrub_body),
        _ => {}
    }
}
