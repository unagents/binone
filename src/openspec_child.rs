//! Binds [`OpenSpecClient`] to `binone-openspec`: openspec-mcp runs as a child
//! process of binone and is reached with an rmcp client. The child starts on
//! the first call that needs it.
//!
//! At the pinned commit openspec-mcp has only `list` / `new` / `status`; every
//! operation of [`OpenSpecClient`] needs something it lacks, so each one
//! returns `ExternalUnavailable { reason: Refused }` whose detail starts with
//! `unsupported_by_openspec_mcp` and names what is missing. Nothing is turned
//! into "no history" or "done".

use crate::boundary::{Artifact, ExternalHistoryEntry, OpenSpecClient};
use crate::config::Config;
use crate::error::{CoreError, ExternalService, Result, UnavailableReason};
use crate::model::RequestId;
use async_trait::async_trait;
use binone_openspec::{OpenspecConfig, OpenspecError, OpenspecService, Operation};
use std::path::PathBuf;
use std::sync::Arc;

pub struct OpenSpecChild {
    inner: OpenspecService,
}

/// `None` when the config names no way to start openspec-mcp (the boundary
/// then stays "not connected").
pub fn from_config(config: &Config) -> Option<Arc<OpenSpecChild>> {
    let o = &config.openspec;
    let data_dir = o.data_dir.clone().unwrap_or_else(|| {
        config
            .storage
            .db_path
            .parent()
            .map(PathBuf::from)
            .unwrap_or_default()
            .join("openspec-data")
    });
    let cfg = match (&o.package_dir, &o.command) {
        (Some(pkg), node) => OpenspecConfig::pinned(
            node.clone().unwrap_or_else(|| "node".into()),
            pkg.clone(),
            data_dir,
        ),
        (None, Some(cmd)) => OpenspecConfig::custom(cmd.clone(), o.args.clone(), data_dir),
        (None, None) => return None,
    };
    Some(Arc::new(OpenSpecChild {
        inner: OpenspecService::new(cfg),
    }))
}

impl OpenSpecChild {
    pub fn new(cfg: OpenspecConfig) -> Self {
        Self {
            inner: OpenspecService::new(cfg),
        }
    }

    pub fn service(&self) -> &OpenspecService {
        &self.inner
    }

    /// Stop the child (idempotent).
    pub async fn shutdown(&self) {
        self.inner.shutdown().await;
    }

    fn unsupported<T>(&self, op: Operation) -> Result<T> {
        match self.inner.unsupported(op) {
            Ok(_) => Err(CoreError::Internal("unsupported op returned Ok".into())),
            Err(e) => Err(map_error(e)),
        }
    }
}

pub fn map_error(e: OpenspecError) -> CoreError {
    let (reason, detail) = match &e {
        OpenspecError::Unavailable { .. } => (UnavailableReason::ConnectionFailed, e.to_string()),
        OpenspecError::ToolFailed(_) | OpenspecError::Unsupported { .. } => {
            (UnavailableReason::Refused, format!("{}: {e}", e.kind()))
        }
    };
    CoreError::ExternalUnavailable {
        service: ExternalService::OpenSpec,
        reason,
        detail,
    }
}

#[async_trait]
impl OpenSpecClient for OpenSpecChild {
    async fn get_artifact(&self, _: &RequestId, _: &str) -> Result<Artifact> {
        self.unsupported(Operation::ArtifactGet)
    }
    async fn history(&self, _: &RequestId) -> Result<Vec<ExternalHistoryEntry>> {
        self.unsupported(Operation::VersionIdentify)
    }
    async fn register_conversation(&self, _: &RequestId, _: &str) -> Result<()> {
        self.unsupported(Operation::ConversationLinkRegister)
    }
    async fn get_conversation(&self, _: &RequestId) -> Result<Option<String>> {
        self.unsupported(Operation::ConversationLinkGet)
    }
}
