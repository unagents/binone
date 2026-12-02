//! Boundaries to external services (bantou, openspec-mcp, memory relay).
//!
//! Only the traits exist in this build; the shipped implementations return
//! "not connected" ([`CoreError::ExternalUnavailable`] with
//! [`UnavailableReason::NotConnected`]). Implementations must follow the
//! contract in each method's doc, in particular for lost responses
//! ([`CoreError::ExternalOutcomeUnknown`]).

use crate::error::{CoreError, ExternalService, Result};
use crate::model::{QuestionId, RequestId};
use crate::openspec::{
    ChangeStatus, NewRequirement, OpenspecError, RequirementDoc, RequirementSummary,
    RequirementUpdate,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Work to hand to the session named after the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchRequest {
    pub request_id: RequestId,
    pub project: String,
    pub step: String,
    pub run_no: u32,
    pub title: String,
    pub body: String,
    pub protocol: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchReceipt {
    /// Identifier on the bantou side, if it returns one.
    pub remote_ref: Option<String>,
}

/// A history entry obtained from an external source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalHistoryEntry {
    pub source: String,
    pub at_ms: i64,
    pub summary: String,
}

/// An artifact (proposal etc.) with the version it was read at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub artifact_ref: String,
    pub version: i64,
    pub content: String,
}

#[async_trait]
pub trait BantouClient: Send + Sync {
    /// Hand work to bantou.
    /// - `Ok`: acceptance confirmed.
    /// - `ExternalUnavailable`: NOT accepted (nothing was sent, or refused).
    /// - `ExternalOutcomeUnknown`: sent, outcome lost. Caller must not resend.
    async fn dispatch(&self, req: &DispatchRequest) -> Result<DispatchReceipt>;

    /// Return the user's answer to the session that asked the question.
    async fn reply(&self, request: &RequestId, question: &QuestionId, answer: &str) -> Result<()>;

    /// Work reports / questions for a request, to be merged into its history.
    async fn history(&self, request: &RequestId) -> Result<Vec<ExternalHistoryEntry>>;
}

#[async_trait]
pub trait OpenSpecClient: Send + Sync {
    /// Artifact content of a request (e.g. a proposal) with its version.
    async fn get_artifact(&self, request: &RequestId, artifact_ref: &str) -> Result<Artifact>;

    /// Artifact/status history of a request.
    async fn history(&self, request: &RequestId) -> Result<Vec<ExternalHistoryEntry>>;

    /// Register / fetch the request <-> conversation identifier mapping.
    async fn register_conversation(&self, request: &RequestId, conversation_id: &str)
        -> Result<()>;
    async fn get_conversation(&self, request: &RequestId) -> Result<Option<String>>;

    /// The `status` of the change `change`, read in the store `store`.
    ///
    /// The failure tells the caller which case it is: not reached, not
    /// connected or no answer in time ([`OpenspecError::Unavailable`],
    /// [`OpenspecError::ConnectionLost`], [`OpenspecError::Timeout`]);
    /// openspec-mcp refused ([`OpenspecError::ToolFailed`], with its text); an
    /// answer that cannot be read ([`OpenspecError::BadAnswer`]); the tool or
    /// an input is not offered, so nothing was sent
    /// ([`OpenspecError::NotSupported`]).
    async fn change_status(
        &self,
        store: &str,
        change: &str,
    ) -> std::result::Result<ChangeStatus, OpenspecError>;

    /// The text of the one document the change `change` has of the artifact
    /// `artifact` (e.g. `"proposal"`), read in the store `store` with `show`.
    /// It is returned as `show` gave it, a frontmatter block at its head
    /// included: nothing is cut off here. Failures as for
    /// [`OpenSpecClient::change_status`].
    async fn document_text(
        &self,
        store: &str,
        change: &str,
        artifact: &str,
    ) -> std::result::Result<String, OpenspecError>;
}

/// Where the content of a request (title, body, state, change) lives when
/// openspec-mcp keeps it: the requirement documents of a store. Only the
/// connected implementation ([`crate::openspec::OpenSpecRemote`]) is
/// `configured`; with the unconnected one binone keeps the content in its own
/// SQLite (see [`crate::content`]).
///
/// The state-changing calls (`create`, `update`) report a lost answer as
/// [`OpenspecError::outcome_unknown`]; they are never resent here.
#[async_trait]
pub trait RequirementClient: Send + Sync {
    /// An openspec-mcp endpoint is set in the configuration.
    fn configured(&self) -> bool;
    /// What the connected openspec-mcp lacks for requirements (empty = nothing).
    async fn missing_tools(&self) -> std::result::Result<Vec<String>, OpenspecError>;
    /// Requirements of `store` (no body).
    async fn list(
        &self,
        store: &str,
    ) -> std::result::Result<Vec<RequirementSummary>, OpenspecError>;
    /// Create a requirement; returns its id.
    async fn create(
        &self,
        store: &str,
        r: &NewRequirement,
    ) -> std::result::Result<String, OpenspecError>;
    /// Update the given items of a requirement; returns its id.
    async fn update(
        &self,
        store: &str,
        id: &str,
        u: &RequirementUpdate,
    ) -> std::result::Result<String, OpenspecError>;
    /// The requirements of `change` in `store`, with their bodies (`show`).
    /// [`OpenspecError::NotSupported`] when openspec-mcp does not offer `show`.
    async fn show_requirements(
        &self,
        store: &str,
        change: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError>;
    /// Whether `show` takes the requirement's `id` (told from its input
    /// schema, not from a version): then a body is read by id, with or
    /// without a change. `false` when `show` is not offered or has no `id`.
    async fn show_takes_id(&self) -> std::result::Result<bool, OpenspecError>;
    /// One requirement of `store` with its body, read by `id` (`show`; no
    /// `change` is sent). [`OpenspecError::NotSupported`] when `show` has no `id`.
    async fn show_requirement_by_id(
        &self,
        store: &str,
        id: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError>;
}

pub struct UnconnectedRequirements;

#[async_trait]
impl RequirementClient for UnconnectedRequirements {
    fn configured(&self) -> bool {
        false
    }
    async fn missing_tools(&self) -> std::result::Result<Vec<String>, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
    async fn list(&self, _: &str) -> std::result::Result<Vec<RequirementSummary>, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
    async fn create(
        &self,
        _: &str,
        _: &NewRequirement,
    ) -> std::result::Result<String, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
    async fn update(
        &self,
        _: &str,
        _: &str,
        _: &RequirementUpdate,
    ) -> std::result::Result<String, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
    async fn show_requirements(
        &self,
        _: &str,
        _: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
    async fn show_takes_id(&self) -> std::result::Result<bool, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
    async fn show_requirement_by_id(
        &self,
        _: &str,
        _: &str,
    ) -> std::result::Result<Vec<RequirementDoc>, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
}

/// Relay of memory-MCP calls from agents on the client side.
#[async_trait]
pub trait MemoryRelay: Send + Sync {
    async fn call(&self, tool: &str, arguments: serde_json::Value) -> Result<serde_json::Value>;
}

pub struct UnconnectedBantou;
pub struct UnconnectedOpenSpec;
pub struct UnconnectedMemory;

#[async_trait]
impl BantouClient for UnconnectedBantou {
    async fn dispatch(&self, _: &DispatchRequest) -> Result<DispatchReceipt> {
        Err(CoreError::not_connected(ExternalService::Bantou))
    }
    async fn reply(&self, _: &RequestId, _: &QuestionId, _: &str) -> Result<()> {
        Err(CoreError::not_connected(ExternalService::Bantou))
    }
    async fn history(&self, _: &RequestId) -> Result<Vec<ExternalHistoryEntry>> {
        Err(CoreError::not_connected(ExternalService::Bantou))
    }
}

#[async_trait]
impl OpenSpecClient for UnconnectedOpenSpec {
    async fn get_artifact(&self, _: &RequestId, _: &str) -> Result<Artifact> {
        Err(CoreError::not_connected(ExternalService::OpenSpec))
    }
    async fn history(&self, _: &RequestId) -> Result<Vec<ExternalHistoryEntry>> {
        Err(CoreError::not_connected(ExternalService::OpenSpec))
    }
    async fn register_conversation(&self, _: &RequestId, _: &str) -> Result<()> {
        Err(CoreError::not_connected(ExternalService::OpenSpec))
    }
    async fn get_conversation(&self, _: &RequestId) -> Result<Option<String>> {
        Err(CoreError::not_connected(ExternalService::OpenSpec))
    }
    async fn change_status(
        &self,
        _: &str,
        _: &str,
    ) -> std::result::Result<ChangeStatus, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
    async fn document_text(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> std::result::Result<String, OpenspecError> {
        Err(OpenspecError::Unavailable("no endpoint is set".into()))
    }
}

#[async_trait]
impl MemoryRelay for UnconnectedMemory {
    async fn call(&self, _: &str, _: serde_json::Value) -> Result<serde_json::Value> {
        Err(CoreError::not_connected(ExternalService::Memory))
    }
}

/// The set of external boundaries handed to the service.
#[derive(Clone)]
pub struct Boundaries {
    pub bantou: Arc<dyn BantouClient>,
    pub openspec: Arc<dyn OpenSpecClient>,
    /// Requirement documents of openspec-mcp (content of a request).
    pub requirements: Arc<dyn RequirementClient>,
    pub memory: Arc<dyn MemoryRelay>,
}

impl Boundaries {
    /// All three unconnected (the only implementation in this build).
    pub fn unconnected() -> Self {
        Boundaries {
            bantou: Arc::new(UnconnectedBantou),
            openspec: Arc::new(UnconnectedOpenSpec),
            requirements: Arc::new(UnconnectedRequirements),
            memory: Arc::new(UnconnectedMemory),
        }
    }
}
