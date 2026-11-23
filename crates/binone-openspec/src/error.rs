//! Errors the callers can tell apart. None of them is ever turned into an
//! empty result ("0 histories", "step done").

use thiserror::Error;

/// Why the child (or the connection to it) is not usable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnavailableReason {
    NodeMissing,
    NodeTooOld,
    PinMismatch,
    SpawnFailed,
    /// The `openspec-reaper` sidecar is not where it is expected (see `OpenspecConfig::reaper`).
    ReaperMissing,
    ExitedEarly,
    NotReady,
    ConnectFailed,
    Crashed,
    CallFailed,
    /// The child did not answer within `call_timeout`; it was killed.
    Timeout,
    /// A start is in progress (started by another caller).
    Starting,
    /// `shutdown()` was called; this is not a crash.
    ShutDown,
}

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum OpenspecError {
    /// The child could not be started, or it is gone. The rest of binone keeps working.
    #[error("openspec-mcp unavailable ({reason:?}): {detail}")]
    Unavailable {
        reason: UnavailableReason,
        detail: String,
    },
    /// The child answered, and the tool reported a failure (the openspec CLI failed).
    #[error("openspec-mcp tool failed: {0}")]
    ToolFailed(String),
    /// The operation needs something openspec-mcp does not have (yet).
    #[error("openspec-mcp does not support `{operation}`: missing {missing}")]
    Unsupported {
        operation: &'static str,
        missing: &'static str,
    },
}

impl OpenspecError {
    pub(crate) fn unavailable(reason: UnavailableReason, detail: impl Into<String>) -> Self {
        Self::Unavailable {
            reason,
            detail: detail.into(),
        }
    }

    /// Stable kind string for the callers (GraphQL / MCP error codes).
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Unavailable { .. } => "external_unavailable",
            Self::ToolFailed(_) => "external_tool_failed",
            Self::Unsupported { .. } => "unsupported_by_openspec_mcp",
        }
    }
}
