//! The detail of a request as the two entry points that answer it return it
//! (GraphQL `requestDetail`, MCP `get_request`): [`Service::get_request`] and
//! the artifacts of the request's change read with `status` (D2). When their
//! presence cannot be read, the answer still succeeds: `artifacts` is empty
//! and one row of the artifact is put in `missing_sources` (D7).

use super::requirement::Listing;
use super::*;
use crate::content::{store_for, ARTIFACT_ITEM};
use crate::frontmatter;
use crate::openspec::OpenspecError;

/// The artifact the detail reports, by its name in openspec-mcp (a value: the
/// code names no artifact).
const REPORTED_ARTIFACT: &str = "proposal";
/// The one word of `status` binone reads (D4): the artifact's file is there.
/// It says nothing of completion or approval.
const PRESENT_WORD: &str = "done";

/// What the detail knows of the change of a request.
enum ChangeOf {
    /// No change is written for the request: nothing is read.
    Unset,
    /// The change `change` of the store `store`.
    Known { store: String, change: String },
    /// The change cannot be known: the row that says why.
    Unknown(MissingSource),
}

/// Detail of the row when the requirement list cannot be read.
const UNLISTABLE_DETAIL: &str = "requirement の一覧が読めず、change の名が分からない";

impl Service {
    /// The detail of a request with `artifacts`: [`Service::get_request`],
    /// then `status` of the request's change once, in the request's store
    /// (D6). Only the two entry points that answer a request's detail call
    /// this; everything else uses [`Service::get_request`], which calls
    /// neither `status` nor `show`.
    pub async fn request_detail(&self, id: &RequestId) -> Result<RequestDetail> {
        let (mut detail, listing) = self.read_detail(id).await?;
        match self.change_of(&detail, listing) {
            ChangeOf::Unset => {}
            ChangeOf::Unknown(row) => detail.missing_sources.push(row),
            ChangeOf::Known { store, change } => match self.artifacts_of(&store, &change).await {
                Ok(v) => detail.artifacts = v,
                Err(row) => detail.missing_sources.push(row),
            },
        }
        Ok(detail)
    }

    /// The store and change of a request: for a request kept as a requirement
    /// its recorded store and the change read from the list; for a request
    /// kept in SQLite the store of its project ([`store_for`]) and its change.
    fn change_of(&self, detail: &RequestDetail, listing: Option<(String, Listing)>) -> ChangeOf {
        let change = detail.request.change_ref.clone().filter(|c| !c.is_empty());
        let store = match listing {
            None => store_for(&detail.request.project, &self.config.openspec.store),
            Some((_, Listing::Unlistable)) => {
                return ChangeOf::Unknown(artifact_row(
                    ErrorKind::ExternalUnavailable,
                    MissingReason::Unavailable,
                    UNLISTABLE_DETAIL.into(),
                ))
            }
            Some((store, Listing::Absent)) => {
                return ChangeOf::Unknown(artifact_row(
                    ErrorKind::NotFound,
                    MissingReason::Unreadable,
                    format!(
                        "依頼 {} が store {store} の requirement の一覧に無い",
                        detail.request.id
                    ),
                ))
            }
            Some((store, Listing::Found)) => store,
        };
        match change {
            None => ChangeOf::Unset,
            Some(change) => ChangeOf::Known { store, change },
        }
    }

    /// The artifacts `status` reports for `change` in `store` (the reported
    /// one only). Present only when its word is `done`; then its document is
    /// read once with `show` in the same store for its approval (D9).
    /// When `status` cannot be read: the row that says why.
    async fn artifacts_of(
        &self,
        store: &str,
        change: &str,
    ) -> std::result::Result<Vec<ArtifactState>, MissingSource> {
        let status = self
            .boundaries
            .openspec
            .change_status(store, change)
            .await
            .map_err(status_row)?;
        let Some(found) = status
            .artifacts
            .into_iter()
            .find(|a| a.id == REPORTED_ARTIFACT)
        else {
            return Ok(Vec::new());
        };
        let present = found.status == PRESENT_WORD;
        let approval = if present {
            self.approval_of(store, change, &found.id).await
        } else {
            Approval::none()
        };
        Ok(vec![ArtifactState {
            present,
            name: found.id,
            status: found.status,
            approval,
        }])
    }

    /// The approval in the frontmatter of the document of `artifact`. Any
    /// failure of `show` is no approval: it is not a row (D9). The text read
    /// is not put in the answer (D3).
    async fn approval_of(&self, store: &str, change: &str, artifact: &str) -> Approval {
        match self
            .boundaries
            .openspec
            .document_text(store, change, artifact)
            .await
        {
            Ok(text) => frontmatter::part(&text).approval,
            Err(_) => Approval::none(),
        }
    }
}

/// The row of the reported artifact for a `status` that could not be read:
/// `unavailable` when openspec-mcp was not reached (or not connected, or did
/// not answer in time); `unreadable` when it answered: a refusal (its text as
/// it is), an answer that cannot be read, or a tool or input it lacks.
fn status_row(e: OpenspecError) -> MissingSource {
    let kind = CoreError::from(e.clone()).kind();
    let (reason, detail) = match e {
        OpenspecError::Unavailable(_)
        | OpenspecError::ConnectionLost { .. }
        | OpenspecError::Timeout { .. } => (MissingReason::Unavailable, e.to_string()),
        OpenspecError::ToolFailed(text) => (MissingReason::Unreadable, text),
        OpenspecError::NotSupported { missing, .. } => (
            MissingReason::Unreadable,
            format!("openspec-mcp does not offer what reading `status` needs: {missing}"),
        ),
        e @ (OpenspecError::BadAnswer { .. } | OpenspecError::Unsupported(_)) => {
            (MissingReason::Unreadable, e.to_string())
        }
    };
    artifact_row(kind, reason, detail)
}

/// A row of `missing_sources` for the reported artifact.
fn artifact_row(kind: ErrorKind, reason: MissingReason, detail: String) -> MissingSource {
    MissingSource {
        service: ExternalService::OpenSpec,
        kind,
        detail,
        item: Some(ARTIFACT_ITEM.into()),
        reason: Some(reason),
        artifact: Some(REPORTED_ARTIFACT.into()),
    }
}
