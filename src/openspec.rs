//! Boundary to the stand-alone openspec-mcp: binone is an MCP client
//! (Streamable HTTP, rmcp) of the endpoint named in the configuration.
//!
//! - No endpoint configured: the boundary stays "not connected"
//!   ([`from_config`] returns `None`).
//! - Endpoint configured but unreachable / dropped / not answering: the call
//!   fails with `ExternalUnavailable { reason: ConnectionFailed }`. Nothing else
//!   in binone is affected.
//! - `new` changes state in openspec-mcp and cannot be redone. Once its request
//!   may have been sent, a missing answer (connection lost, or time limit) is
//!   `ExternalOutcomeUnknown`: it is never resent automatically. A failure
//!   before sending (cannot connect) stays `ExternalUnavailable`. A failure
//!   that cannot be placed before or after sending counts as "after" for `new`.
//!   `list` and `status` only read, so they stay `ExternalUnavailable`.
//! - A connection is made when a call needs it and dropped when a call shows it
//!   is broken; the next call connects again. There is no reconnect loop.
//! - Every connect and every call has a time limit.
//! - Operations that need something openspec-mcp does not have yet are refused
//!   with `ExternalUnavailable { reason: Refused }` whose detail starts with
//!   `unsupported_by_openspec_mcp`. They are never turned into "no history"
//!   or "done".
//!
//! No header is sent by default. [`OpenSpecRemote::with_header_hook`] is the
//! insertion point for headers added at connect time (the names and shape of
//! the schema-discovery header are not decided here).

use crate::boundary::{Artifact, ExternalHistoryEntry, OpenSpecClient};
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
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

/// Returns the headers to add to a new connection. Called on every connect.
pub type HeaderHook = Arc<dyn Fn() -> Vec<(String, String)> + Send + Sync>;

/// What openspec-mcp (tools `list`, `new`, `status` only) cannot do yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    SchemaGet,
    SchemaRegister,
    InstructionGet,
    ArtifactRegister,
    ArtifactGet,
    VersionIdentify,
    ConversationLinkRegister,
    ConversationLinkGet,
}

/// Every unsupported operation.
pub const UNSUPPORTED_OPERATIONS: [Operation; 8] = [
    Operation::SchemaGet,
    Operation::SchemaRegister,
    Operation::InstructionGet,
    Operation::ArtifactRegister,
    Operation::ArtifactGet,
    Operation::VersionIdentify,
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
            Self::ArtifactGet => "artifact_get",
            Self::VersionIdentify => "version_identify",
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
            Self::ArtifactGet => "an artifact read tool",
            Self::VersionIdentify => "version identification of changes / artifacts",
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
}

impl OpenspecError {
    /// Stable kind string.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unavailable(_) | Self::ConnectionLost { .. } | Self::Timeout { .. } => {
                "external_unavailable"
            }
            Self::ToolFailed(_) => "external_tool_failed",
            Self::Unsupported(_) => "unsupported_by_openspec_mcp",
        }
    }
}

impl From<OpenspecError> for CoreError {
    fn from(e: OpenspecError) -> Self {
        let service = ExternalService::OpenSpec;
        match &e {
            // `new` changes state: a lost answer may mean it was done.
            OpenspecError::Timeout { tool: "new", .. }
            | OpenspecError::ConnectionLost { tool: "new", .. } => {
                CoreError::ExternalOutcomeUnknown {
                    service,
                    detail: e.to_string(),
                }
            }
            OpenspecError::Unavailable(_)
            | OpenspecError::ConnectionLost { .. }
            | OpenspecError::Timeout { .. } => CoreError::ExternalUnavailable {
                service,
                reason: UnavailableReason::ConnectionFailed,
                detail: e.to_string(),
            },
            OpenspecError::ToolFailed(_) | OpenspecError::Unsupported(_) => {
                CoreError::ExternalUnavailable {
                    service,
                    reason: UnavailableReason::Refused,
                    detail: format!("{}: {e}", e.kind()),
                }
            }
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

/// Text of a successful tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub text: String,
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

    /// `new`: the change name, then options.
    pub async fn new_change(
        &self,
        args: &[&str],
    ) -> std::result::Result<ToolOutput, OpenspecError> {
        self.call("new", args).await
    }

    /// `status`.
    pub async fn status_of(&self, args: &[&str]) -> std::result::Result<ToolOutput, OpenspecError> {
        self.call("status", args).await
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
                let text = res
                    .content
                    .iter()
                    .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n");
                if res.is_error == Some(true) {
                    Err(OpenspecError::ToolFailed(text))
                } else {
                    Ok(ToolOutput { text })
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

fn unsupported<T>(op: Operation) -> Result<T> {
    Err(OpenspecError::Unsupported(op).into())
}

#[async_trait]
impl OpenSpecClient for OpenSpecRemote {
    async fn get_artifact(&self, _: &RequestId, _: &str) -> Result<Artifact> {
        unsupported(Operation::ArtifactGet)
    }
    async fn history(&self, _: &RequestId) -> Result<Vec<ExternalHistoryEntry>> {
        unsupported(Operation::VersionIdentify)
    }
    async fn register_conversation(&self, _: &RequestId, _: &str) -> Result<()> {
        unsupported(Operation::ConversationLinkRegister)
    }
    async fn get_conversation(&self, _: &RequestId) -> Result<Option<String>> {
        unsupported(Operation::ConversationLinkGet)
    }
}
