//! The detail of a request as the two entry points that answer it return it
//! (GraphQL `requestDetail`, MCP `get_request`): [`Service::get_request`] and
//! the artifacts of the request's change read with `status` (D2).

use super::requirement::Listing;
use super::*;
use crate::content::store_for;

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
}

impl Service {
    /// The detail of a request with `artifacts`: [`Service::get_request`],
    /// then `status` of the request's change once, in the request's store
    /// (D6). Only the two entry points that answer a request's detail call
    /// this; everything else uses [`Service::get_request`], which calls
    /// neither `status` nor `show`.
    pub async fn request_detail(&self, id: &RequestId) -> Result<RequestDetail> {
        let (mut detail, listing) = self.read_detail(id).await?;
        let change_of = self.change_of(&detail, listing);
        if let ChangeOf::Known { store, change } = change_of {
            detail.artifacts = self.artifacts_of(&store, &change).await;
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
            Some((store, _)) => store,
        };
        match change {
            None => ChangeOf::Unset,
            Some(change) => ChangeOf::Known { store, change },
        }
    }

    /// The artifacts `status` reports for `change` in `store` (the reported
    /// one only). Present only when its word is `done`.
    async fn artifacts_of(&self, store: &str, change: &str) -> Vec<ArtifactState> {
        let Ok(status) = self.boundaries.openspec.change_status(store, change).await else {
            return Vec::new();
        };
        status
            .artifacts
            .into_iter()
            .filter(|a| a.id == REPORTED_ARTIFACT)
            .take(1)
            .map(|a| ArtifactState {
                present: a.status == PRESENT_WORD,
                name: a.id,
                status: a.status,
                approval: Approval::none(),
            })
            .collect()
    }
}
