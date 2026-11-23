//! Error type shared by every entry point (GraphQL, MCP, scheduler).
//!
//! Callers must be able to tell apart: bad input, missing target, state/version
//! conflict, external service unavailable, and external outcome unknown.
//! An unconnected external service is never reported as "empty history" or
//! "step finished"; it is always [`CoreError::ExternalUnavailable`].

use serde::{Deserialize, Serialize};

/// Which external service a failure belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalService {
    Bantou,
    OpenSpec,
    Memory,
}

impl ExternalService {
    pub fn as_str(self) -> &'static str {
        match self {
            ExternalService::Bantou => "bantou",
            ExternalService::OpenSpec => "openspec",
            ExternalService::Memory => "memory",
        }
    }
}

impl std::fmt::Display for ExternalService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why an external service could not be used (the request was NOT accepted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    /// No client is wired in yet (this build).
    NotConnected,
    /// The connection attempt failed; nothing was sent.
    ConnectionFailed,
    /// The service answered with an explicit refusal.
    Refused,
}

impl UnavailableReason {
    pub fn as_str(self) -> &'static str {
        match self {
            UnavailableReason::NotConnected => "not_connected",
            UnavailableReason::ConnectionFailed => "connection_failed",
            UnavailableReason::Refused => "refused",
        }
    }
}

/// Coarse classification, handy for mapping to GraphQL / MCP error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    InvalidInput,
    NotFound,
    Conflict,
    ExternalUnavailable,
    ExternalOutcomeUnknown,
    Internal,
}

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("invalid input: {0}")]
    InvalidInput(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("external service unavailable: {service} ({}): {detail}", .reason.as_str())]
    ExternalUnavailable {
        service: ExternalService,
        reason: UnavailableReason,
        detail: String,
    },
    /// The request may or may not have been accepted. Never resend automatically.
    #[error("external outcome unknown: {service}: {detail}")]
    ExternalOutcomeUnknown {
        service: ExternalService,
        detail: String,
    },
    #[error("internal error: {0}")]
    Internal(String),
}

impl CoreError {
    pub fn kind(&self) -> ErrorKind {
        match self {
            CoreError::InvalidInput(_) => ErrorKind::InvalidInput,
            CoreError::NotFound(_) => ErrorKind::NotFound,
            CoreError::Conflict(_) => ErrorKind::Conflict,
            CoreError::ExternalUnavailable { .. } => ErrorKind::ExternalUnavailable,
            CoreError::ExternalOutcomeUnknown { .. } => ErrorKind::ExternalOutcomeUnknown,
            CoreError::Internal(_) => ErrorKind::Internal,
        }
    }

    pub fn not_connected(service: ExternalService) -> Self {
        CoreError::ExternalUnavailable {
            service,
            reason: UnavailableReason::NotConnected,
            detail: "no client is connected".into(),
        }
    }
}

impl From<rusqlite::Error> for CoreError {
    fn from(e: rusqlite::Error) -> Self {
        CoreError::Internal(format!("storage: {e}"))
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        CoreError::Internal(format!("serialization: {e}"))
    }
}

pub type Result<T> = std::result::Result<T, CoreError>;
