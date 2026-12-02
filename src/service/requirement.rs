//! Operations on requests whose content (title, body, state, change) is kept
//! as a requirement in openspec-mcp, and the routing between that and the
//! SQLite implementation.
//!
//! The `*_routed` functions are what the entry points (GraphQL, MCP) call. A
//! request is routed by where its content lives: a request with a row in
//! `request_content` is a requirement; everything else is the SQLite
//! implementation (the plain `save_draft`, `submit_request`, ... of
//! [`Service`], unchanged). A new draft is a requirement when openspec-mcp is
//! configured. The provisional rules are in [`crate::content`].

use super::*;
use crate::content::{
    lane_for_status, status_for_lane, store_for, stores_to_list, BODY_ITEM, LIST_ITEMS,
    STATUS_DRAFT, STATUS_OPEN,
};
use crate::openspec::RequirementDoc;
use std::collections::HashMap;

/// Where a request's requirement is (design D3).
#[derive(Debug, Clone)]
pub enum Located {
    /// The first store read that lists it, and its row there.
    Found {
        store: String,
        item: RequirementSummary,
    },
    /// Every store was read and none lists it.
    Missing,
    /// Some store could not be read and none read lists it: `(store, cause)`,
    /// and the kind of the first store's failure (refused, not reached, ...).
    Undecided {
        unread: Vec<(String, String)>,
        reason: crate::error::UnavailableReason,
    },
}

/// The requirements of the stores looked at, by id.
type Index = HashMap<String, RequirementSummary>;

fn content_err(e: OpenspecError, attempted: serde_json::Value) -> CoreError {
    if e.outcome_unknown() {
        return CoreError::ContentOutcomeUnknown {
            detail: e.to_string(),
            attempted,
        };
    }
    match e {
        OpenspecError::NotSupported { missing, .. } => CoreError::ContentUnsupported {
            missing: vec![missing],
        },
        e => e.into(),
    }
}

fn nonempty(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.is_empty())
}

impl Service {
    /// A new draft is kept as a requirement (an openspec-mcp endpoint is set).
    fn requirements_configured(&self) -> bool {
        self.boundaries.requirements.configured()
    }

    /// Which implementation is in effect, and whether it can save. For
    /// `requirement` this asks openspec-mcp which tools it offers.
    pub async fn content_info(&self) -> ContentInfo {
        if !self.requirements_configured() {
            // Without an endpoint nothing is saved (requests are not kept in
            // binone's database).
            return ContentInfo {
                backend: ContentBackend::Requirement,
                supported: false,
                missing_tools: vec![],
                detail: Some("not_connected: no openspec-mcp endpoint is set".into()),
            };
        }
        match self.boundaries.requirements.missing_tools().await {
            Ok(missing) => ContentInfo {
                backend: ContentBackend::Requirement,
                supported: missing.is_empty(),
                missing_tools: missing,
                detail: None,
            },
            Err(e) => ContentInfo {
                backend: ContentBackend::Requirement,
                supported: false,
                missing_tools: vec![],
                detail: Some(e.to_string()),
            },
        }
    }

    /// `Err(ContentUnsupported)` naming what is missing, `Err(..)` when
    /// openspec-mcp cannot be asked.
    async fn ensure_requirements_supported(&self) -> Result<()> {
        let missing = self
            .boundaries
            .requirements
            .missing_tools()
            .await
            .map_err(CoreError::from)?;
        if missing.is_empty() {
            Ok(())
        } else {
            Err(CoreError::ContentUnsupported { missing })
        }
    }

    fn check_kind(&self, kind: &str) -> Result<()> {
        let settings = self.settings()?;
        if !kind.is_empty()
            && !settings.kinds.is_empty()
            && !settings.kinds.contains(&kind.to_string())
        {
            return Err(CoreError::InvalidInput(format!("unknown kind: {kind}")));
        }
        Ok(())
    }

    /// `list` of each store once; the requirements by id.
    async fn requirement_index(&self, stores: &[String]) -> Result<Index> {
        let mut seen: Vec<&String> = Vec::new();
        let mut index = Index::new();
        for s in stores {
            if seen.contains(&s) {
                continue;
            }
            seen.push(s);
            let items = self
                .boundaries
                .requirements
                .list(s)
                .await
                .map_err(|e| content_err(e, serde_json::Value::Null))?;
            for i in items {
                index.insert(i.id.clone(), i);
            }
        }
        Ok(index)
    }

    /// The stores read for requests: the registered projects' stores by
    /// name, then the default store (design D3).
    pub(crate) fn stores_to_read(&self) -> Result<Vec<String>> {
        let mut projects = self.store.projects()?;
        projects.sort();
        Ok(stores_to_list(&projects, &self.config.openspec.store))
    }

    /// The store of request `id`: `list` of each store to read, in order; the
    /// first store that has it (design D3).
    pub async fn locate_requirement(&self, id: &str) -> Result<Located> {
        self.ensure_connected()?;
        let mut unread: Vec<(String, String)> = Vec::new();
        let mut reason = None;
        for s in self.stores_to_read()? {
            match self.boundaries.requirements.list(&s).await {
                Ok(items) => {
                    if let Some(item) = items.into_iter().find(|i| i.id == id) {
                        return Ok(Located::Found { store: s, item });
                    }
                }
                Err(e) => {
                    let cause = CoreError::from(e);
                    if reason.is_none() {
                        reason = Some(match &cause {
                            CoreError::ExternalUnavailable { reason, .. } => *reason,
                            _ => crate::error::UnavailableReason::ConnectionFailed,
                        });
                    }
                    let text = match cause {
                        CoreError::ExternalUnavailable { detail, .. }
                        | CoreError::ExternalOutcomeUnknown { detail, .. } => detail,
                        other => other.to_string(),
                    };
                    unread.push((s, text));
                }
            }
        }
        if unread.is_empty() {
            Ok(Located::Missing)
        } else {
            Ok(Located::Undecided {
                unread,
                reason: reason.unwrap_or(crate::error::UnavailableReason::ConnectionFailed),
            })
        }
    }

    /// Fails with `not_connected` (openspec) when no openspec-mcp endpoint
    /// is set; operations that need it call this first and send nothing.
    pub(crate) fn ensure_connected(&self) -> Result<()> {
        if self.requirements_configured() {
            Ok(())
        } else {
            Err(CoreError::not_connected(ExternalService::OpenSpec))
        }
    }

    /// The store and the `list` row of request `id` (D3), read just before
    /// something is sent for it. Not listed in any store: not found. Not
    /// told because a store could not be read: openspec-mcp is unavailable,
    /// naming the stores not read.
    async fn current_requirement(&self, id: &RequestId) -> Result<(String, RequirementSummary)> {
        match self.locate_requirement(id.as_str()).await? {
            Located::Found { store, item } => Ok((store, item)),
            Located::Missing => Err(CoreError::NotFound(format!(
                "request {id} is not in any store of openspec-mcp"
            ))),
            Located::Undecided { unread, reason } => Err(undecided_err(id, &unread, reason)),
        }
    }

    /// The version of request `id` read again after a send: the update time
    /// of its requirement, or 0 when it cannot be read (D6).
    async fn version_now(&self, id: &RequestId) -> Version {
        match self.locate_requirement(id.as_str()).await {
            Ok(Located::Found { item, .. }) => version_of(&item),
            _ => Version(0),
        }
    }

    // ---- save ------------------------------------------------------------

    /// Save a new or edited draft. New: a requirement is created in
    /// openspec-mcp (when it is configured) and its id becomes the request's
    /// id. Edit: routed by where the request's content lives. See
    /// [`Service::save_draft`] for the SQLite implementation.
    pub async fn save_draft_routed(&self, input: SaveDraft) -> Result<Request> {
        // Nothing is sent and nothing is kept in binone's database.
        self.ensure_connected()?;
        match input.id.clone() {
            None => self.create_draft_requirement(input).await,
            Some(id) => match self.store.content_store(&id)? {
                Some(_) => self.update_draft_requirement(input, &id).await,
                None => self.save_draft(input),
            },
        }
    }

    fn attempted_of(input: &SaveDraft) -> serde_json::Value {
        serde_json::json!({
            "id": input.id.as_ref().map(|i| i.as_str()),
            "version": input.base_version.map(|v| v.0),
            "title": input.title,
            "body": input.body,
            "project": input.project.trim(),
            "kind": input.kind,
            "tags": input.tags,
            "protocol": input.protocol,
            "change": input.change_ref,
            "title_unchanged": input.title_unchanged,
            "body_unchanged": input.body_unchanged,
        })
    }

    async fn create_draft_requirement(&self, input: SaveDraft) -> Result<Request> {
        self.check_kind(&input.kind)?;
        if input.title.trim().is_empty() {
            return Err(CoreError::InvalidInput(
                "a title is required to save a new draft in openspec-mcp".into(),
            ));
        }
        self.ensure_requirements_supported().await?;
        let project = input.project.trim().to_string();
        let store = store_for(&project, &self.config.openspec.store);
        let change = nonempty(input.change_ref.clone());
        let new = NewRequirement {
            title: input.title.clone(),
            body: input.body.clone(),
            status: Some(STATUS_DRAFT.into()),
            change: change.clone(),
        };
        let attempted = Self::attempted_of(&input);
        let id = self
            .boundaries
            .requirements
            .create(&store, &new)
            .await
            .map_err(|e| content_err(e, attempted))?;
        let now = now_ms();
        // Title, body and change live in openspec-mcp; no copy is kept here.
        let row = Request {
            id: RequestId::new(id.clone()),
            title: String::new(),
            project: project.clone(),
            kind: input.kind.clone(),
            tags: dedup(input.tags.clone()),
            protocol: nonempty(input.protocol.clone()),
            change_ref: None,
            lane: Lane::new(Lane::DRAFT),
            body: String::new(),
            version: Version(1),
            created_ms: now,
            updated_ms: now,
            body_missing: true,
        };
        if let Err(e) = self.store.insert_request_with_content(&row, &store) {
            // the requirement exists in openspec-mcp but binone could not record it
            tracing::error!(requirement = %id, store = %store, error = %e,
                "created a requirement but could not record it");
            return Err(e);
        }
        if !project.is_empty() {
            self.store.add_project(&project, now)?;
        }
        // The answer to this call carries what the caller just sent.
        let version = self.version_now(&row.id).await;
        let sent = Request {
            title: input.title,
            body: input.body,
            change_ref: change,
            body_missing: false,
            version,
            ..row
        };
        Ok(self.as_requested_or_read(sent).await)
    }

    async fn update_draft_requirement(&self, input: SaveDraft, id: &RequestId) -> Result<Request> {
        let base = input.base_version.ok_or_else(|| {
            CoreError::InvalidInput("base_version is required to update a draft".into())
        })?;
        let cur = self.load(id)?;
        self.ensure_allowed(&cur, Operation::SaveDraft)?;
        if !input.title_unchanged && input.title.trim().is_empty() {
            return Err(CoreError::InvalidInput(
                "the title of a draft kept in openspec-mcp cannot be made empty".into(),
            ));
        }
        if !input.kind_unchanged {
            self.check_kind(&input.kind)?;
        }
        let change = if input.change_unchanged {
            None
        } else {
            nonempty(input.change_ref.clone())
        };
        let update = RequirementUpdate {
            status: None,
            change: change.clone(),
            title: (!input.title_unchanged).then(|| input.title.clone()),
            body: (!input.body_unchanged).then(|| input.body.clone()),
        };
        // Just before sending: the requirement must still have the version
        // the caller read (its update time, D6); else nothing is sent.
        let (store, item) = self.current_requirement(id).await?;
        let store = store.as_str();
        if version_of(&item) != base {
            return Err(CoreError::Conflict(format!(
                "request {id} was changed elsewhere (updated at {}, given version {})",
                version_of(&item).0,
                base.0
            )));
        }
        // Managed fields only: openspec-mcp is not called.
        if update != RequirementUpdate::default() {
            self.ensure_requirements_supported().await?;
            let attempted = Self::attempted_of(&input);
            self.boundaries
                .requirements
                .update(store, id.as_str(), &update)
                .await
                .map_err(|e| content_err(e, attempted))?;
        }
        let now = now_ms();
        let next = Request {
            project: if input.project_unchanged {
                cur.project.clone()
            } else {
                input.project.trim().to_string()
            },
            kind: if input.kind_unchanged {
                cur.kind.clone()
            } else {
                input.kind.clone()
            },
            tags: if input.tags_unchanged {
                cur.tags.clone()
            } else {
                dedup(input.tags.clone())
            },
            protocol: if input.protocol_unchanged {
                cur.protocol.clone()
            } else {
                nonempty(input.protocol.clone())
            },
            updated_ms: now.max(cur.updated_ms),
            ..cur
        };
        if !self.store.update_request_row(&next, None)? {
            return Err(CoreError::NotFound(format!(
                "request {id} is not recorded in binone (openspec-mcp may already hold the new content)"
            )));
        }
        let next = Request {
            version: if update == RequirementUpdate::default() {
                version_of(&item)
            } else {
                self.version_now(id).await
            },
            ..next
        };
        if !next.project.is_empty() {
            self.store.add_project(&next.project, now)?;
        }
        let mut title = if update.title.is_some() {
            input.title.clone()
        } else {
            String::new()
        };
        let mut change_ref = change;
        // The answer carries what was sent; an item that was not sent is what
        // is stored. When the body was not sent `as_read` reads it all; when
        // it was sent the title and change are read here (one `list`). If that
        // cannot be read the save still succeeded and they stay as `request`
        // shows an unreadable one: an empty title, no change.
        if update.body.is_some() && (update.title.is_none() || input.change_unchanged) {
            if let Ok(index) = self.requirement_index(&[store.to_string()]).await {
                if let Some(q) = index.get(id.as_str()) {
                    if update.title.is_none() {
                        title = q.title.clone().unwrap_or_default();
                    }
                    if input.change_unchanged {
                        change_ref = q.change.clone();
                    }
                }
            }
        }
        let sent = Request {
            title,
            body: if update.body.is_some() {
                input.body
            } else {
                String::new()
            },
            change_ref,
            body_missing: update.body.is_none(),
            ..next
        };
        Ok(self.as_requested_or_read(sent).await)
    }

    /// What `request` would answer for `r`, for the answer of a save or a
    /// submit that carries no title or body of its own (`body_missing`): the
    /// request as read, and why its body cannot be read (the `reason` of
    /// `requestDetail.missing_sources` for the item `body`). A request whose
    /// body is present, or one that cannot be read now, is returned as it is.
    pub async fn as_read(&self, r: Request) -> (Request, Option<String>) {
        if !r.body_missing {
            return (r, None);
        }
        match self.get_request(&r.id).await {
            Ok(d) => {
                let reason = d
                    .missing_sources
                    .iter()
                    .find(|m| m.item.as_deref() == Some(BODY_ITEM))
                    .and_then(|m| m.reason)
                    .map(|x| x.as_str().to_string());
                (d.request, reason)
            }
            Err(_) => (r, None),
        }
    }

    /// [`Self::as_read`] for the requests of a batch answer: the requests are
    /// in input order, each with its reason.
    pub async fn as_read_batch(&self, mut b: SubmitBatch) -> (SubmitBatch, Vec<Option<String>>) {
        let mut reasons = Vec::new();
        let mut out = Vec::new();
        for r in std::mem::take(&mut b.requests) {
            let (r, reason) = self.as_read(r).await;
            out.push(r);
            reasons.push(reason);
        }
        b.requests = out;
        (b, reasons)
    }

    // ---- todo ------------------------------------------------------------

    /// The judgment for each item, with the store, title, change and version
    /// (update time, D6) of the requests that are requirements read from the
    /// `list` of their store (D3) just before anything is sent; the store is
    /// `None` for a request kept in SQLite or one that is refused as not
    /// found. A refusal is `Ok(Err(..))`.
    #[allow(clippy::type_complexity)]
    async fn judge_all_routed(
        &self,
        items: &[(RequestId, Version)],
    ) -> Result<(
        Vec<std::result::Result<Request, SubmitRefusal>>,
        Vec<Option<String>>,
    )> {
        let mut backed: Vec<bool> = Vec::new();
        for (id, _) in items {
            backed.push(self.store.content_store(id)?.is_some());
        }
        if backed.iter().any(|b| *b) {
            self.ensure_requirements_supported().await?;
        }
        let mut out = Vec::new();
        let mut stores = Vec::new();
        for ((id, v), backed) in items.iter().zip(&backed) {
            if !backed {
                out.push(self.judge_submit(id, *v)?);
                stores.push(None);
                continue;
            }
            match self.locate_requirement(id.as_str()).await? {
                Located::Missing => {
                    out.push(Err(SubmitRefusal {
                        code: RefusalCode::NotFound,
                        missing: vec![],
                        message: format!("not found: requirement {id} in openspec-mcp"),
                    }));
                    stores.push(None);
                }
                Located::Undecided { unread, reason } => {
                    return Err(undecided_err(id, &unread, reason))
                }
                Located::Found { store, item: r } => {
                    let title = r.title.clone().unwrap_or_default();
                    let now = version_of(&r);
                    out.push(
                        self.judge_submit_with(id, *v, Some(&title), Some(now))?
                            .map(|mut q| {
                                q.title = title;
                                q.change_ref = r.change.clone();
                                q.body_missing = true;
                                q.version = now;
                                q
                            }),
                    );
                    stores.push(Some(store));
                }
            }
        }
        Ok((out, stores))
    }

    /// Dry run of [`Service::submit_request_routed`]: changes nothing.
    pub async fn check_submit_routed(
        &self,
        id: &RequestId,
        version: Version,
    ) -> Result<SubmitCheck> {
        self.ensure_connected()?;
        let j = self
            .judge_all_routed(&[(id.clone(), version)])
            .await?
            .0
            .remove(0);
        Ok(SubmitCheck::from_judgment(id, j.map(|_| ())))
    }

    /// draft -> todo. A requirement gets `status: open` in openspec-mcp
    /// first, then binone records the lane; a lane change that cannot be
    /// recorded is followed by an attempt to put the status back to `draft`.
    pub async fn submit_request_routed(&self, id: &RequestId, version: Version) -> Result<Request> {
        self.ensure_connected()?;
        if self.store.content_store(id)?.is_none() {
            return self.submit_request(id, version);
        }
        let (mut judged, mut stores) = self.judge_all_routed(&[(id.clone(), version)]).await?;
        let cur = match judged.remove(0) {
            Ok(cur) => cur,
            Err(refusal) => return Err(CoreError::SubmitRefused(refusal)),
        };
        let store = stores.remove(0).expect("a requirement that was judged");
        let open = RequirementUpdate {
            status: Some(status_for_lane(Lane::TODO).into()),
            ..Default::default()
        };
        let mut attempted = serde_json::json!({ "id": id.as_str(), "status": STATUS_OPEN });
        if let Err(e) = self
            .boundaries
            .requirements
            .update(&store, id.as_str(), &open)
            .await
        {
            if e.outcome_unknown() {
                // It may have been applied: try to return it to draft, as in a batch.
                let back = self.put_back_to_draft(&store, id.as_str()).await;
                attempted["returned_to_draft"] = back.into();
                let mut err = content_err(e, attempted);
                if let CoreError::ContentOutcomeUnknown { detail, .. } = &mut err {
                    detail.push_str(if back {
                        "; it was returned to draft"
                    } else {
                        "; it could not be returned to draft and may be `open` in openspec-mcp"
                    });
                }
                return Err(err);
            }
            return Err(content_err(e, attempted));
        }
        let next = Self::todo_of(&cur, now_ms());
        let written = self
            .store
            .update_request_row(&next, Some((ActionKind::Register, None, None)));
        if !matches!(written, Ok(true)) {
            let back = self.put_back_to_draft(&store, id.as_str()).await;
            if !back {
                // say so: the requirement is `open` in openspec-mcp, the request a draft here
                return Err(CoreError::Conflict(format!(
                    "request {id} could not be recorded as a todo in binone and could not be \
                     returned to draft: it is still `open` in openspec-mcp"
                )));
            }
            return match written {
                Ok(_) => Err(CoreError::NotFound(format!(
                    "request {id} is not recorded in binone"
                ))),
                Err(e) => Err(e),
            };
        }
        Ok(Request {
            version: self.version_now(id).await,
            ..next
        })
    }

    /// Best effort: `status` of the requirement back to `draft`. `false` = it
    /// could not be done.
    async fn put_back_to_draft(&self, store: &str, id: &str) -> bool {
        let back = RequirementUpdate {
            status: Some(STATUS_DRAFT.into()),
            ..Default::default()
        };
        self.boundaries
            .requirements
            .update(store, id, &back)
            .await
            .is_ok()
    }

    /// Turn several drafts into todos all together or not at all.
    ///
    /// SQLite-only items behave as in [`Service::submit_requests`]. When some
    /// items are requirements: every item is judged first (nothing is sent if
    /// one is refused); then the `status: open` updates are sent one by one,
    /// in input order; only when all succeeded is SQLite written, in one
    /// transaction. If an update fails (or its answer is lost), the ones done
    /// (and the failed one, when its outcome is unknown) are returned to
    /// `draft`; items that could not be returned are in `unreverted`. The
    /// result is `ok: false` with the per-item codes `content_update_failed`,
    /// `rolled_back`, `rollback_failed`, `not_attempted`. When the first
    /// update stops before sending because openspec-mcp does not offer what
    /// it needs, nothing was sent and the result is `Err(ContentUnsupported)`.
    pub async fn submit_requests_routed(
        &self,
        items: &[(RequestId, Version)],
    ) -> Result<SubmitBatch> {
        self.ensure_connected()?;
        let mut backed = false;
        for (id, _) in items {
            backed |= self.store.content_store(id)?.is_some();
        }
        if !backed {
            return self.submit_requests(items);
        }
        if items.is_empty() {
            return Err(CoreError::InvalidInput("items must not be empty".into()));
        }
        let mut seen = std::collections::HashSet::new();
        for (id, _) in items {
            if !seen.insert(id.as_str()) {
                return Err(CoreError::InvalidInput(format!(
                    "request {id} is listed more than once"
                )));
            }
        }
        // Every item is checked against its store's `list` before the first
        // one is sent.
        let (judged, stores) = self.judge_all_routed(items).await?;
        if judged.iter().any(|j| j.is_err()) {
            return Ok(SubmitBatch::refused(items, judged));
        }
        let open = RequirementUpdate {
            status: Some(STATUS_OPEN.into()),
            ..Default::default()
        };
        let mut done: Vec<usize> = Vec::new();
        let mut failed: Option<(usize, OpenspecError)> = None;
        for (i, store) in stores.iter().enumerate() {
            let Some(store) = store else { continue };
            match self
                .boundaries
                .requirements
                .update(store, items[i].0.as_str(), &open)
                .await
            {
                Ok(_) => done.push(i),
                Err(e) => {
                    failed = Some((i, e));
                    break;
                }
            }
        }
        if let Some((k, e)) = failed {
            // Nothing was sent yet and the update stopped before sending
            // (openspec-mcp does not offer what it needs): as for one todo,
            // the answer is that openspec-mcp cannot be used.
            if done.is_empty() && matches!(e, OpenspecError::NotSupported { .. }) {
                return Err(content_err(e, serde_json::Value::Null));
            }
            return Ok(self
                .undo_batch(items, &stores, &done, k, e, STATUS_OPEN)
                .await);
        }
        let now = now_ms();
        let writes: Vec<_> = judged
            .iter()
            .map(|j| {
                let cur = j.as_ref().expect("checked above");
                (Self::todo_of(cur, now), (ActionKind::Register, None, None))
            })
            .collect();
        // Stored rows keep no title/body/change; the answer shows what was read.
        let written = self.store.update_request_rows(&writes);
        if matches!(written, Ok(true)) {
            let mut requests = Vec::new();
            for (r, _) in writes {
                requests.push(Request {
                    version: self.version_now(&r.id).await,
                    ..r
                });
            }
            return Ok(SubmitBatch {
                ok: true,
                results: items
                    .iter()
                    .map(|(id, _)| SubmitCheck::from_judgment(id, Ok(())))
                    .collect(),
                requests,
                unreverted: vec![],
            });
        }
        // The write did not happen: put the statuses back, then say why.
        let mut stuck = Vec::new();
        for &i in &done {
            if let Some(store) = &stores[i] {
                if !self.put_back_to_draft(store, items[i].0.as_str()).await {
                    stuck.push(items[i].0.as_str().to_string());
                }
            }
        }
        if !stuck.is_empty() {
            // The ids that stayed `open` must reach the caller, also when the
            // write failed for a storage reason: say it in the result.
            let why = match &written {
                Err(_) => "binone could not record the todos",
                Ok(_) => "some requests are not recorded in binone",
            };
            let results = (0..items.len())
                .map(|i| {
                    let id = items[i].0.as_str();
                    let (code, message) = if stuck.iter().any(|x| x == id) {
                        (
                            RefusalCode::RollbackFailed,
                            format!("{why}; it could not be returned to draft in openspec-mcp"),
                        )
                    } else if done.contains(&i) {
                        (
                            RefusalCode::RolledBack,
                            format!("{why}; updated to `open` and returned to draft"),
                        )
                    } else {
                        (
                            RefusalCode::NotAttempted,
                            "nothing was sent for this item".to_string(),
                        )
                    };
                    SubmitCheck {
                        id: id.to_string(),
                        ok: false,
                        code: Some(code),
                        missing: vec![],
                        message,
                    }
                })
                .collect();
            return Ok(SubmitBatch {
                ok: false,
                results,
                requests: vec![],
                unreverted: stuck,
            });
        }
        match written {
            Err(e) => Err(e),
            Ok(_) => Err(CoreError::NotFound(
                "some requests are not recorded in binone; nothing was changed".into(),
            )),
        }
    }

    /// An update failed at item `k`: put the done ones (and `k` when its
    /// outcome is unknown) back to draft and describe every item.
    async fn undo_batch(
        &self,
        items: &[(RequestId, Version)],
        stores: &[Option<String>],
        done: &[usize],
        k: usize,
        e: OpenspecError,
        _from: &str,
    ) -> SubmitBatch {
        let unknown = e.outcome_unknown();
        let mut to_revert: Vec<usize> = done.to_vec();
        if unknown {
            to_revert.push(k);
        }
        let mut reverted: Vec<usize> = Vec::new();
        let mut unreverted: Vec<usize> = Vec::new();
        for i in to_revert {
            let store = stores[i].as_deref().expect("only requirements were sent");
            if self.put_back_to_draft(store, items[i].0.as_str()).await {
                reverted.push(i);
            } else {
                unreverted.push(i);
            }
        }
        let item = |i: usize, code: RefusalCode, message: String| SubmitCheck {
            id: items[i].0.as_str().to_string(),
            ok: false,
            code: Some(code),
            missing: vec![],
            message,
        };
        let results = (0..items.len())
            .map(|i| {
                if i == k {
                    let tail = if unknown {
                        if unreverted.contains(&k) {
                            "; its outcome is unknown and it could not be returned to draft"
                        } else {
                            "; its outcome was unknown, it was returned to draft"
                        }
                    } else {
                        ""
                    };
                    item(
                        i,
                        RefusalCode::ContentUpdateFailed,
                        format!("openspec-mcp did not take `status: open`: {e}{tail}"),
                    )
                } else if unreverted.contains(&i) {
                    item(
                        i,
                        RefusalCode::RollbackFailed,
                        "updated to `open` and could not be returned to draft in openspec-mcp"
                            .into(),
                    )
                } else if reverted.contains(&i) {
                    item(
                        i,
                        RefusalCode::RolledBack,
                        "updated to `open` and returned to draft".into(),
                    )
                } else {
                    item(
                        i,
                        RefusalCode::NotAttempted,
                        "nothing was sent for this item".into(),
                    )
                }
            })
            .collect();
        SubmitBatch {
            ok: false,
            results,
            requests: vec![],
            unreverted: unreverted
                .into_iter()
                .map(|i| items[i].0.as_str().to_string())
                .collect(),
        }
    }

    // ---- read ------------------------------------------------------------

    /// Requests for the list view. With openspec-mcp configured, the
    /// requirements it lists (in the registered projects' stores, then the
    /// default store) are joined with binone's managed fields and lanes; a
    /// requirement binone has no row for gets its lane from its status and
    /// empty managed fields. Rows kept in SQLite are listed as before.
    pub async fn list_requests_routed(&self, filter: &ListFilter) -> Result<Vec<RequestSummary>> {
        self.ensure_connected()?;
        if !self.requirements_configured() {
            return self.list_requests(filter);
        }
        let backed = self.store.content_stores()?;
        let stores = self.stores_to_read()?;
        self.ensure_requirements_supported().await?;
        let index = self.requirement_index(&stores).await?;

        let mut rows: Vec<RequestSummary> = Vec::new();
        for r in self.store.all_requests()? {
            let current_step = self
                .store
                .steps(&r.id)?
                .into_iter()
                .find(|s| s.status == StepStatus::Active)
                .map(|s| s.key);
            let mut summary = RequestSummary {
                id: r.id.clone(),
                version: r.version,
                title: r.title,
                project: r.project,
                kind: r.kind,
                tags: r.tags,
                lane: r.lane,
                current_step,
                updated_ms: r.updated_ms,
                change: r.change_ref,
            };
            if backed.contains_key(r.id.as_str()) {
                if let Some(q) = index.get(r.id.as_str()) {
                    summary.title = q.title.clone().unwrap_or_default();
                    summary.change = q.change.clone();
                    summary.version = version_of(q);
                    summary.updated_ms = q.updated_at.unwrap_or(0).max(summary.updated_ms);
                }
            }
            rows.push(summary);
        }
        let known: std::collections::HashSet<String> =
            rows.iter().map(|r| r.id.as_str().to_string()).collect();
        for q in index.values() {
            if known.contains(&q.id) {
                continue;
            }
            rows.push(RequestSummary {
                id: RequestId::new(q.id.clone()),
                version: version_of(q),
                title: q.title.clone().unwrap_or_default(),
                project: String::new(),
                kind: String::new(),
                tags: vec![],
                lane: lane_for_status(q.status.as_deref()),
                current_step: None,
                updated_ms: q.updated_at.unwrap_or(0),
                change: q.change.clone(),
            });
        }
        let rows = rows
            .into_iter()
            .filter(|r| filter.project.as_ref().is_none_or(|p| &r.project == p))
            .filter(|r| filter.kinds.is_empty() || filter.kinds.contains(&r.kind))
            .filter(|r| filter.tags.is_empty() || r.tags.iter().any(|t| filter.tags.contains(t)));
        let mut rows: Vec<RequestSummary> = rows.collect();
        match filter.sort {
            SortOrder::ProjectAsc => rows.sort_by(|a, b| {
                a.project
                    .cmp(&b.project)
                    .then(b.updated_ms.cmp(&a.updated_ms))
                    .then(a.id.as_str().cmp(b.id.as_str()))
            }),
            SortOrder::ProjectDesc => rows.sort_by(|a, b| {
                b.project
                    .cmp(&a.project)
                    .then(b.updated_ms.cmp(&a.updated_ms))
                    .then(a.id.as_str().cmp(b.id.as_str()))
            }),
            SortOrder::UpdatedDesc => rows.sort_by(|a, b| {
                b.updated_ms
                    .cmp(&a.updated_ms)
                    .then(a.id.as_str().cmp(b.id.as_str()))
            }),
            SortOrder::UpdatedAsc => rows.sort_by(|a, b| {
                a.updated_ms
                    .cmp(&b.updated_ms)
                    .then(a.id.as_str().cmp(b.id.as_str()))
            }),
        }
        Ok(rows)
    }

    /// The detail of a request that cannot be drawn because no openspec-mcp
    /// endpoint is set (D4, D11): no lane, no body, and the rows of the
    /// title, status and change and of the body, each saying there is no
    /// endpoint. What binone keeps (steps, waits, intakes, notes, bantou's
    /// history) stays.
    pub(super) fn mark_undrawable(&self, detail: &mut RequestDetail) {
        let e = CoreError::not_connected(ExternalService::OpenSpec);
        detail.lane = None;
        detail.content = ContentBackend::Requirement;
        detail.request.body_missing = true;
        detail.request.body = String::new();
        detail.missing_sources.push(MissingSource {
            service: ExternalService::OpenSpec,
            kind: e.kind(),
            detail: e.to_string(),
            item: Some(LIST_ITEMS.into()),
            reason: None,
            artifact: None,
        });
        detail.missing_sources.push(body_missing_source(
            e.kind(),
            MissingReason::Unavailable,
            e.to_string(),
        ));
    }

    /// What `get_request` adds for a request kept as a requirement: title and
    /// change from `list`, and the body from `show` (artifact `requirement`)
    /// by id when its `show` takes `id`, else by change when the requirement has one. When
    /// the body cannot be read it is a source that could not be read, with a
    /// [`MissingReason`]; an empty body is never made up.
    /// Fill `detail` with the content read from openspec-mcp. Returns
    /// whether the request was found in the requirement list of `store`.
    pub(super) async fn apply_requirement_content(
        &self,
        detail: &mut RequestDetail,
        store: &str,
    ) -> Listing {
        detail.content = ContentBackend::Requirement;
        detail.request.body_missing = true;
        detail.request.body = String::new();
        let found = match self.requirement_index(&[store.to_string()]).await {
            Ok(index) => index.get(detail.request.id.as_str()).cloned(),
            Err(e) => {
                detail.missing_sources.push(body_missing_source(
                    ErrorKind::ExternalUnavailable,
                    MissingReason::Unavailable,
                    "the requirement could not be listed, so its change is not known".into(),
                ));
                detail.missing_sources.push(MissingSource {
                    service: ExternalService::OpenSpec,
                    kind: e.kind(),
                    detail: e.to_string(),
                    item: Some(LIST_ITEMS.into()),
                    reason: None,
                    artifact: None,
                });
                return Listing::Unlistable(e);
            }
        };
        let Some(q) = found else {
            detail.missing_sources.push(body_missing_source(
                ErrorKind::NotFound,
                MissingReason::NotFound,
                format!("requirement {} is not in store {store}", detail.request.id),
            ));
            detail.missing_sources.push(MissingSource {
                service: ExternalService::OpenSpec,
                kind: ErrorKind::NotFound,
                detail: format!("requirement {} is not in store {store}", detail.request.id),
                item: Some(LIST_ITEMS.into()),
                reason: None,
                artifact: None,
            });
            return Listing::Absent;
        };
        detail.request.title = q.title.clone().unwrap_or_default();
        detail.request.change_ref = q.change.clone();
        if let Some(at) = q.updated_at {
            detail.request.updated_ms = detail.request.updated_ms.max(at);
        }
        detail.request.version = version_of(&q);
        let id = detail.request.id.as_str().to_string();
        // A peer whose `show` takes `id` reads the body by id, with or without
        // a change (and no change is sent). Told by the input schema, not by a
        // version; if that cannot be told, the call by change decides below.
        let by_id = matches!(self.boundaries.requirements.show_takes_id().await, Ok(true));
        let (result, what) = if by_id {
            (
                self.boundaries
                    .requirements
                    .show_requirement_by_id(store, &id)
                    .await,
                format!("`show` of requirement {id}"),
            )
        } else {
            let Some(change) = q.change.filter(|c| !c.is_empty()) else {
                detail.missing_sources.push(body_missing_source(
                    ErrorKind::ExternalUnavailable,
                    MissingReason::ChangeNotSet,
                    CHANGE_UNSET_DETAIL.into(),
                ));
                return Listing::Found;
            };
            (
                self.boundaries
                    .requirements
                    .show_requirements(store, &change)
                    .await,
                format!("`show` of change {change}"),
            )
        };
        match result {
            // The body is returned as `show` has it: nothing is trimmed or added.
            Ok(docs) => match docs.into_iter().find(|d| d.id == id) {
                Some(d) => {
                    detail.request.body = d.body;
                    detail.request.body_missing = false;
                }
                None => detail.missing_sources.push(body_missing_source(
                    ErrorKind::NotFound,
                    MissingReason::NotFound,
                    format!("{what} did not return requirement {id}"),
                )),
            },
            Err(OpenspecError::NotSupported { missing, .. }) => {
                detail.missing_sources.push(body_missing_source(
                    ErrorKind::ExternalUnavailable,
                    MissingReason::ShowUnsupported,
                    format!("openspec-mcp does not offer what reading a body needs: {missing}"),
                ))
            }
            Err(OpenspecError::ToolFailed(text)) => {
                detail.missing_sources.push(body_missing_source(
                    ErrorKind::NotFound,
                    MissingReason::NotFound,
                    format!("{what} was refused: {text}"),
                ))
            }
            Err(e) => {
                let e = CoreError::from(e);
                detail.missing_sources.push(body_missing_source(
                    e.kind(),
                    MissingReason::Unavailable,
                    e.to_string(),
                ))
            }
        }
        Listing::Found
    }

    /// One request read from its requirement (D4): the store from
    /// [`Service::locate_requirement`], then one `show` by id; title, state,
    /// change, update time and body come from that answer, the managed items
    /// and the body from its frontmatter block, the lane from the state. No
    /// row of binone's database is needed. Fails when the request cannot be
    /// found (not found) or its store cannot be told; when `show` cannot be
    /// read the request is the list's row with no body, and the reason.
    pub async fn read_requirement(
        &self,
        id: &RequestId,
    ) -> Result<(Request, Option<MissingReason>)> {
        let (store, item) = match self.locate_requirement(id.as_str()).await? {
            Located::Found { store, item } => (store, item),
            Located::Missing => return Err(CoreError::NotFound(format!("request {id}"))),
            Located::Undecided { unread, reason } => {
                return Err(undecided_err(id, &unread, reason))
            }
        };
        let listed = RequirementDoc {
            id: item.id.clone(),
            title: item.title.clone(),
            status: item.status.clone(),
            change: item.change.clone(),
            updated_at: item.updated_at,
            body: String::new(),
        };
        // A peer whose `show` takes `id` is asked by id; any other by the
        // change, when the requirement has one (as `get_request` does).
        let by_id = matches!(self.boundaries.requirements.show_takes_id().await, Ok(true));
        let result = if by_id {
            self.boundaries
                .requirements
                .show_requirement_by_id(&store, id.as_str())
                .await
        } else {
            match item.change.clone().filter(|c| !c.is_empty()) {
                Some(change) => {
                    self.boundaries
                        .requirements
                        .show_requirements(&store, &change)
                        .await
                }
                None => {
                    let r = Some(MissingReason::ChangeNotSet);
                    return Ok((self.requirement_request(id, listed, r), r));
                }
            }
        };
        let (doc, missing) = match result {
            Ok(docs) => match docs.into_iter().find(|d| d.id == id.as_str()) {
                Some(d) => (d, None),
                None => (listed, Some(MissingReason::NotFound)),
            },
            Err(OpenspecError::NotSupported { .. }) => {
                (listed, Some(MissingReason::ShowUnsupported))
            }
            Err(OpenspecError::ToolFailed(_)) => (listed, Some(MissingReason::NotFound)),
            Err(_) => (listed, Some(MissingReason::Unavailable)),
        };
        Ok((self.requirement_request(id, doc, missing), missing))
    }

    /// The request read from requirement `doc`; no body when it is
    /// `missing`.
    fn requirement_request(
        &self,
        id: &RequestId,
        doc: RequirementDoc,
        missing: Option<MissingReason>,
    ) -> Request {
        let text = crate::frontmatter::read_request(&doc.body);
        let at = doc.updated_at.unwrap_or(0);
        Request {
            id: id.clone(),
            title: doc.title.unwrap_or_default(),
            project: text.managed.project,
            kind: text.managed.kind,
            tags: text.managed.tags,
            protocol: nonempty(Some(text.managed.protocol)),
            change_ref: nonempty(doc.change),
            lane: lane_for_status(doc.status.as_deref()),
            body: if missing.is_some() {
                String::new()
            } else {
                text.body
            },
            version: Version(at),
            created_ms: at,
            updated_ms: at,
            body_missing: missing.is_some(),
        }
    }

    /// The answer of a save: what was sent, unless the peer reads bodies by
    /// id; then it is what `request` answers right after (the body as read,
    /// with `body_missing`), so the two never differ.
    async fn as_requested_or_read(&self, sent: Request) -> Request {
        if !matches!(self.boundaries.requirements.show_takes_id().await, Ok(true)) {
            return sent;
        }
        match self.get_request(&sent.id).await {
            Ok(d) => d.request,
            Err(_) => sent,
        }
    }
}

/// Whether a request kept as a requirement was found in the requirement list
/// of its store.
#[derive(Debug)]
pub(super) enum Listing {
    /// Listed: its title, state and change were read.
    Found,
    /// The list was read and the request is not in it.
    Absent,
    /// The list could not be read: the failure of the list.
    Unlistable(CoreError),
}

/// Said when a requirement has no change and `show` reads by change only.
const CHANGE_UNSET_DETAIL: &str = "change が未記入のため、openspec-mcp から本文を読めません";

fn body_missing_source(kind: ErrorKind, reason: MissingReason, detail: String) -> MissingSource {
    MissingSource {
        service: ExternalService::OpenSpec,
        kind,
        detail,
        item: Some(BODY_ITEM.into()),
        reason: Some(reason),
        artifact: None,
    }
}

/// The version of a request kept as a requirement: the update time of its
/// requirement (D6); 0 when the list gives none.
fn version_of(item: &RequirementSummary) -> Version {
    Version(item.updated_at.unwrap_or(0))
}

/// The store of request `id` cannot be told: a store could not be read.
/// The store of `id` cannot be told: the failure takes the kind of the
/// first store not read (`reason`) and names every store not read and why.
fn undecided_err(
    id: &RequestId,
    unread: &[(String, String)],
    reason: crate::error::UnavailableReason,
) -> CoreError {
    let stores: Vec<String> = unread.iter().map(|(s, e)| format!("{s} ({e})")).collect();
    CoreError::ExternalUnavailable {
        service: ExternalService::OpenSpec,
        reason,
        detail: format!(
            "the store of request {id} cannot be told: not read: {}",
            stores.join(", ")
        ),
    }
}
