//! Service layer: every operation of the server spec (§4) as a function.
//! GraphQL and MCP entry points only wrap these; the scheduler shares the same
//! progression rules ([`crate::progression`]), so the same operation gives the
//! same result whichever entry point it came through.

use crate::boundary::{Artifact, Boundaries};
use crate::config::{validate_lanes, Config};
use crate::content::{ContentBackend, ContentInfo};
use crate::openspec::{NewRequirement, OpenspecError, RequirementSummary, RequirementUpdate};

mod detail;
mod requirement;
use crate::error::{CoreError, ErrorKind, ExternalService, RefusalCode, Result, SubmitRefusal};
use crate::keys::ApiKey;
use crate::model::*;
use crate::progression::{allowed_operations, Operation};
use crate::store::Store;
pub use requirement::Located;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::sync::Arc;

const SETTINGS_KEY: &str = "settings";

/// Settings editable at run time (persisted in the database; seeded from the
/// config file on first start). The key-issuing IP ranges are NOT here: the
/// config file is their source of truth.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub lanes: Vec<LaneDef>,
    pub kinds: Vec<String>,
    pub scheduler_interval_secs: u64,
    pub bantou_endpoint: Option<String>,
    pub memory_endpoint: Option<String>,
}

impl Settings {
    pub fn from_config(c: &Config) -> Self {
        Settings {
            lanes: c.lanes.clone(),
            kinds: c.kinds.clone(),
            scheduler_interval_secs: c.scheduler.interval_secs,
            bantou_endpoint: c.bantou.endpoint.clone(),
            memory_endpoint: c.memory.endpoint.clone(),
        }
    }

    pub fn validate(&self) -> Result<()> {
        validate_lanes(&self.lanes)?;
        if self.scheduler_interval_secs == 0 {
            return Err(CoreError::InvalidInput(
                "scheduler_interval_secs must be > 0".into(),
            ));
        }
        Ok(())
    }
}

/// Settings plus read-only values that come from the config file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsView {
    pub settings: Settings,
    pub allowed_ranges: Vec<String>,
    pub allowed_origins: Vec<String>,
    pub listen_port: u16,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SaveDraft {
    /// `None` = create. `Some` = update and `base_version` is required.
    pub id: Option<RequestId>,
    pub base_version: Option<Version>,
    pub title: String,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub protocol: Option<String>,
    pub change_ref: Option<String>,
    pub body: String,
    /// The caller did not send a title (it is unchanged): the stored one is
    /// kept; for a request kept as a requirement it is not sent to
    /// openspec-mcp (a blank title is never sent there).
    pub title_unchanged: bool,
    /// The caller did not send a body (it is unchanged); same as above.
    pub body_unchanged: bool,
    /// Same meaning for the other fields: not sent = unchanged, sent (even
    /// empty) = set. Only matters for an update; a new draft starts empty.
    pub project_unchanged: bool,
    pub kind_unchanged: bool,
    pub tags_unchanged: bool,
    pub protocol_unchanged: bool,
    pub change_unchanged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    ProjectAsc,
    ProjectDesc,
    #[default]
    UpdatedDesc,
    UpdatedAsc,
}

/// Within a field values are OR-ed; between fields AND-ed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListFilter {
    pub project: Option<String>,
    pub kinds: Vec<String>,
    pub tags: Vec<String>,
    pub sort: SortOrder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestSummary {
    pub id: RequestId,
    /// Optimistic-lock version at the time of the read.
    pub version: Version,
    pub title: String,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
    /// The real lane. Display-time folding of hidden lanes is the client's job.
    pub lane: Lane,
    pub current_step: Option<String>,
    pub updated_ms: i64,
    /// Name of the change of the requirement; `None` = not written yet.
    pub change: Option<String>,
}

/// A request of the list view that carries no managed field: the lane, the
/// change and the version only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestLane {
    pub id: RequestId,
    /// The update time of the requirement.
    pub version: Version,
    pub title: String,
    /// The lane read from the state of the requirement.
    pub lane: Lane,
    pub updated_ms: i64,
    /// Name of the change of the requirement; `None` = not written yet.
    pub change: Option<String>,
}

/// Result of the judgment "may this draft become a todo?" for one request.
/// `code` / `missing` / `message` are only meaningful when `ok` is false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitCheck {
    pub id: String,
    pub ok: bool,
    pub code: Option<RefusalCode>,
    pub missing: Vec<String>,
    pub message: String,
}

impl SubmitCheck {
    fn from_judgment(id: &RequestId, j: std::result::Result<(), SubmitRefusal>) -> Self {
        match j {
            Ok(()) => SubmitCheck {
                id: id.as_str().to_string(),
                ok: true,
                code: None,
                missing: vec![],
                message: String::new(),
            },
            Err(r) => SubmitCheck {
                id: id.as_str().to_string(),
                ok: false,
                code: Some(r.code),
                missing: r.missing,
                message: r.message,
            },
        }
    }
}

/// Outcome of a batch submit. `ok` = every request became a todo (and
/// `requests` holds their new state, in input order); otherwise nothing
/// changed, `requests` is empty and `results` says why, per item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SubmitBatch {
    pub ok: bool,
    pub results: Vec<SubmitCheck>,
    pub requests: Vec<Request>,
    /// Ids that openspec-mcp has as `open` but binone could not return to
    /// draft after a failed batch (binone has them as drafts). Empty normally.
    pub unreverted: Vec<String>,
}

impl SubmitBatch {
    fn refused(
        items: &[(RequestId, Version)],
        judged: Vec<std::result::Result<Request, SubmitRefusal>>,
    ) -> Self {
        SubmitBatch {
            ok: false,
            results: items
                .iter()
                .zip(judged)
                .map(|((id, _), j)| SubmitCheck::from_judgment(id, j.map(|_| ())))
                .collect(),
            requests: vec![],
            unreverted: vec![],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// `binone` (user operations), `bantou`, or `openspec`.
    pub source: String,
    pub at_ms: i64,
    pub summary: String,
}

/// An information source that could not be read. Never read this as "empty".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingSource {
    pub service: ExternalService,
    pub kind: ErrorKind,
    pub detail: String,
    /// Which item could not be read (`body`, `title, steps, change`); absent
    /// when the whole source could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
    /// Why the item could not be read, as a kind a client can tell apart;
    /// absent when the source gives no such distinction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<MissingReason>,
    /// On a row whose `item` is [`crate::content::ARTIFACT_ITEM`] (an artifact
    /// of the request's change whose presence could not be read): the name of
    /// that artifact (e.g. `proposal`). Absent on every other row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
}

/// Why an item of a request kept in openspec-mcp could not be read: the body
/// (`item` `body`), or the presence of an artifact of the request's change
/// (`item` [`crate::content::ARTIFACT_ITEM`], e.g. the proposal). The rows of
/// an artifact use only `unavailable` and `unreadable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingReason {
    /// The requirement has no `change`, and `show` reads by change.
    ChangeNotSet,
    /// openspec-mcp offers no `show` (or one that lacks an input item).
    ShowUnsupported,
    /// `show` did not return this requirement (or refused the change).
    NotFound,
    /// openspec-mcp could not be reached or did not answer (or the
    /// requirements could not be listed, so the change is not known).
    Unavailable,
    /// openspec-mcp answered, but what was asked could not be read from it:
    /// it refused (the detail is its text), its answer could not be read, it
    /// lacks the tool or an input (nothing was sent), or the request is not
    /// in its requirement list.
    Unreadable,
}

impl MissingReason {
    pub fn as_str(self) -> &'static str {
        match self {
            MissingReason::ChangeNotSet => "change_not_set",
            MissingReason::ShowUnsupported => "show_unsupported",
            MissingReason::NotFound => "not_found",
            MissingReason::Unavailable => "unavailable",
            MissingReason::Unreadable => "unreadable",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequestDetail {
    pub request: Request,
    /// Common lane and schema-specific steps are returned separately. `None`
    /// when the request cannot be drawn (no openspec-mcp endpoint): then the
    /// entry points give the request's title, change, version and lane as
    /// null, never as values (D4).
    pub lane: Option<Lane>,
    pub steps: Vec<Step>,
    pub waits: Vec<Wait>,
    pub intakes: Vec<Intake>,
    pub allowed_operations: Vec<Operation>,
    /// Newest first.
    pub history: Vec<HistoryEntry>,
    pub missing_sources: Vec<MissingSource>,
    /// Where this request's content (title, body, state, change) is kept.
    pub content: ContentBackend,
    pub external_notes: Vec<ExternalNote>,
    /// The artifacts of the request's change as `status` reports them (only
    /// the proposal in this build). Made for each answer, never stored.
    #[serde(default)]
    pub artifacts: Vec<ArtifactState>,
}

/// One artifact of a request's change. Which artifact it is is the value of
/// `name` (e.g. `proposal`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactState {
    /// The artifact's name as `status` gives it.
    pub name: String,
    /// The word `status` gave for it, as it is (an unknown word too).
    pub status: String,
    /// `status` said `done`: its file is there. Says nothing of completion
    /// or approval.
    pub present: bool,
    pub approval: Approval,
}

/// The approval written in the frontmatter of an artifact's document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub state: ApprovalState,
    /// `YYYY-MM-DD` as written; only when `state` is `approved` (the item is
    /// left out otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_at: Option<String>,
}

impl Approval {
    /// No approval (anything but both items written in their form).
    pub fn none() -> Self {
        Approval {
            state: ApprovalState::None,
            approved_at: None,
        }
    }

    /// Approved on `date` (`YYYY-MM-DD`).
    pub fn approved(date: impl Into<String>) -> Self {
        Approval {
            state: ApprovalState::Approved,
            approved_at: Some(date.into()),
        }
    }
}

/// `approved`, or `none` (not approved, or not written in the form read).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Approved,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Decision {
    Approve,
    /// Revision instruction (must not be blank); a re-proposal is awaited.
    Revise {
        instruction: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecideApproval {
    pub request_id: RequestId,
    pub proposal_ref: String,
    pub proposal_version: i64,
    pub decision: Decision,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnswerQuestion {
    pub request_id: RequestId,
    pub question_id: QuestionId,
    pub choice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMcpConfig {
    pub path: String,
    pub transport: String,
    pub port: u16,
    pub auth: String,
}

pub struct Service {
    store: Arc<Store>,
    config: Arc<Config>,
    boundaries: Boundaries,
}

impl Service {
    /// Build the service; seeds persisted settings from the config on first start.
    pub fn new(store: Arc<Store>, config: Arc<Config>, boundaries: Boundaries) -> Result<Service> {
        config.validate()?;
        let svc = Service {
            store,
            config,
            boundaries,
        };
        if svc.store.get_setting(SETTINGS_KEY)?.is_none() {
            svc.save_settings(&Settings::from_config(&svc.config))?;
        }
        // Claims left by a process that went down before recording the outcome
        // become "outcome unknown" (held, not resent).
        svc.store.recover_claimed_intakes(now_ms())?;
        Ok(svc)
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }
    pub fn config(&self) -> &Arc<Config> {
        &self.config
    }
    pub fn boundaries(&self) -> &Boundaries {
        &self.boundaries
    }

    // ---- keys -----------------------------------------------------------

    /// Issue a key if `peer` (the socket peer; never X-Forwarded-For) is in the
    /// configured ranges. `None` = outside the range (reply 403).
    pub fn issue_key(&self, peer: IpAddr) -> Result<Option<ApiKey>> {
        if !self.config.ip_allowed(peer) {
            return Ok(None);
        }
        let key = ApiKey::generate();
        self.store.add_key(&key, now_ms())?;
        Ok(Some(key))
    }

    pub fn verify_key(&self, presented: &ApiKey) -> Result<bool> {
        self.store.key_is_valid(presented)
    }

    // ---- settings -------------------------------------------------------

    fn save_settings(&self, s: &Settings) -> Result<()> {
        self.store
            .set_setting(SETTINGS_KEY, &serde_json::to_string(s)?)
    }

    pub fn settings(&self) -> Result<Settings> {
        match self.store.get_setting(SETTINGS_KEY)? {
            Some(v) => Ok(serde_json::from_str(&v)?),
            None => Ok(Settings::from_config(&self.config)),
        }
    }

    pub fn get_settings(&self) -> Result<SettingsView> {
        Ok(SettingsView {
            settings: self.settings()?,
            allowed_ranges: self.config.keys.allowed_ranges.clone(),
            allowed_origins: self.config.http.allowed_origins.clone(),
            listen_port: self.config.server.port,
        })
    }

    pub fn update_settings(&self, new: Settings) -> Result<SettingsView> {
        new.validate()?;
        // A lane that still has requests cannot be removed.
        for r in self.store.all_requests()? {
            if !new.lanes.iter().any(|l| l.name == r.lane.0) {
                return Err(CoreError::Conflict(format!(
                    "lane {} is in use by request {}",
                    r.lane, r.id
                )));
            }
        }
        self.save_settings(&new)?;
        self.get_settings()
    }

    pub fn get_agent_mcp_config(&self) -> AgentMcpConfig {
        AgentMcpConfig {
            path: "/mcp".into(),
            transport: "streamable_http".into(),
            port: self.config.server.port,
            auth: "bearer".into(),
        }
    }

    // ---- projects -------------------------------------------------------

    pub fn create_project(&self, name: &str) -> Result<String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(CoreError::InvalidInput("project name is empty".into()));
        }
        self.store.add_project(name, now_ms())?;
        Ok(name.to_string())
    }

    pub fn list_projects(&self) -> Result<Vec<String>> {
        self.store.projects()
    }

    // ---- requests -------------------------------------------------------

    fn load(&self, id: &RequestId) -> Result<Request> {
        self.store
            .get_request(id)?
            .ok_or_else(|| CoreError::NotFound(format!("request {id}")))
    }

    fn ensure_allowed(&self, req: &Request, op: Operation) -> Result<()> {
        let waits = self.store.waits(&req.id)?;
        if allowed_operations(req, &waits).contains(&op) {
            Ok(())
        } else {
            Err(CoreError::Conflict(format!(
                "operation {op:?} is not allowed for request {} in lane {}",
                req.id, req.lane
            )))
        }
    }

    /// Save a new or edited draft. Incomplete fields are allowed. Updates
    /// require the version read earlier; a stale version is a conflict.
    pub fn save_draft(&self, input: SaveDraft) -> Result<Request> {
        let settings = self.settings()?;
        let keeps_kind = input.id.is_some() && input.kind_unchanged;
        if !keeps_kind
            && !input.kind.is_empty()
            && !settings.kinds.is_empty()
            && !settings.kinds.contains(&input.kind)
        {
            return Err(CoreError::InvalidInput(format!(
                "unknown kind: {}",
                input.kind
            )));
        }
        let now = now_ms();
        let tags = dedup(input.tags);
        let saved = match input.id {
            None => {
                let r = Request {
                    id: RequestId::generate(),
                    title: input.title,
                    project: input.project.trim().to_string(),
                    kind: input.kind,
                    tags,
                    protocol: input.protocol.filter(|p| !p.is_empty()),
                    change_ref: input.change_ref.filter(|p| !p.is_empty()),
                    lane: Lane::new(Lane::DRAFT),
                    body: input.body,
                    version: Version(1),
                    created_ms: now,
                    updated_ms: now,
                    body_missing: false,
                };
                self.store.insert_request(&r)?;
                r
            }
            Some(id) => {
                let base = input.base_version.ok_or_else(|| {
                    CoreError::InvalidInput("base_version is required to update a draft".into())
                })?;
                let cur = self.load(&id)?;
                self.ensure_allowed(&cur, Operation::SaveDraft)?;
                if cur.version != base {
                    return Err(CoreError::Conflict(format!(
                        "request {id} was changed (stored version {}, given {})",
                        cur.version.0, base.0
                    )));
                }
                // A field that was not sent is unchanged; only a sent (even
                // empty) value replaces it.
                let next = Request {
                    title: if input.title_unchanged {
                        cur.title.clone()
                    } else {
                        input.title
                    },
                    project: if input.project_unchanged {
                        cur.project.clone()
                    } else {
                        input.project.trim().to_string()
                    },
                    kind: if input.kind_unchanged {
                        cur.kind.clone()
                    } else {
                        input.kind
                    },
                    tags: if input.tags_unchanged {
                        cur.tags.clone()
                    } else {
                        tags
                    },
                    protocol: if input.protocol_unchanged {
                        cur.protocol.clone()
                    } else {
                        input.protocol.filter(|p| !p.is_empty())
                    },
                    change_ref: if input.change_unchanged {
                        cur.change_ref.clone()
                    } else {
                        input.change_ref.filter(|p| !p.is_empty())
                    },
                    body: if input.body_unchanged {
                        cur.body.clone()
                    } else {
                        input.body
                    },
                    version: Version(cur.version.0 + 1),
                    updated_ms: now.max(cur.updated_ms),
                    ..cur
                };
                if !self.store.update_request_cas(&next, base, None)? {
                    return Err(CoreError::Conflict(format!("request {id} was changed")));
                }
                next
            }
        };
        if !saved.project.is_empty() {
            self.store.add_project(&saved.project, now)?;
        }
        Ok(saved)
    }

    /// The one judgment of "may this draft become a todo now?", shared by the
    /// dry-run check, the batch and the single submit. Order: exists, is a
    /// draft, version matches, fields complete (all missing fields are
    /// listed). Reads only. `Err` is a storage failure; a refusal is `Ok(Err(..))`.
    fn judge_submit(
        &self,
        id: &RequestId,
        version: Version,
    ) -> Result<std::result::Result<Request, SubmitRefusal>> {
        let Some(cur) = self.store.get_request(id)? else {
            return Ok(Err(SubmitRefusal {
                code: RefusalCode::NotFound,
                missing: vec![],
                message: format!("not found: request {id}"),
            }));
        };
        self.judge_submit_of(cur, version, None, None)
    }

    /// [`Service::judge_submit`] for a request already read: `cur` (for a
    /// request kept as a requirement: built from its `list` row and the
    /// frontmatter of its body, with the title of the requirement), and
    /// `version` compared with `current` when given (the update time of its
    /// requirement, D6) instead of the version of `cur`.
    pub(crate) fn judge_submit_of(
        &self,
        cur: Request,
        version: Version,
        title: Option<&str>,
        current: Option<Version>,
    ) -> Result<std::result::Result<Request, SubmitRefusal>> {
        let id = &cur.id;
        let refuse = |code, missing: Vec<String>, message: String| {
            Ok(Err(SubmitRefusal {
                code,
                missing,
                message,
            }))
        };
        let waits = self.store.waits(&cur.id)?;
        if !allowed_operations(&cur, &waits).contains(&Operation::SubmitRequest) {
            return refuse(
                RefusalCode::NotDraft,
                vec![],
                format!(
                    "operation SubmitRequest is not allowed for request {} in lane {}",
                    cur.id, cur.lane
                ),
            );
        }
        let now = current.unwrap_or(cur.version);
        if now != version {
            return refuse(
                RefusalCode::VersionConflict,
                vec![],
                format!(
                    "request {id} was changed (current version {}, given {})",
                    now.0, version.0
                ),
            );
        }
        let mut missing = Vec::new();
        if title.unwrap_or(&cur.title).trim().is_empty() {
            missing.push("title".to_string());
        }
        if cur.project.is_empty() {
            missing.push("project".to_string());
        }
        if cur.protocol.as_deref().unwrap_or("").is_empty() {
            missing.push("protocol".to_string());
        }
        if !missing.is_empty() {
            let msg = format!(
                "request {id} cannot become a todo yet: missing {}",
                missing.join(", ")
            );
            return refuse(RefusalCode::Incomplete, missing, msg);
        }
        Ok(Ok(cur))
    }

    fn todo_of(cur: &Request, now: i64) -> Request {
        Request {
            lane: Lane::new(Lane::TODO),
            version: Version(cur.version.0 + 1),
            updated_ms: now.max(cur.updated_ms),
            ..cur.clone()
        }
    }

    /// Dry run of `submit_request`: changes nothing.
    pub fn check_submit(&self, id: &RequestId, version: Version) -> Result<SubmitCheck> {
        Ok(SubmitCheck::from_judgment(
            id,
            self.judge_submit(id, version)?.map(|_| ()),
        ))
    }

    /// draft -> todo. Requires the version the caller looked at and a
    /// confirmed protocol.
    pub fn submit_request(&self, id: &RequestId, version: Version) -> Result<Request> {
        let cur = match self.judge_submit(id, version)? {
            Ok(cur) => cur,
            Err(refusal) => return Err(CoreError::SubmitRefused(refusal)),
        };
        let next = Self::todo_of(&cur, now_ms());
        if !self.store.update_request_cas(
            &next,
            version,
            Some((ActionKind::Register, None, None)),
        )? {
            return Err(CoreError::Conflict(format!("request {id} was changed")));
        }
        Ok(next)
    }

    /// Turn several drafts into todos all together or not at all. Only when
    /// every item passes the same judgment as `submit_request` are they
    /// written, in one transaction (one `register` action per request). If any
    /// item is refused, nothing changes and the per-item results come back.
    /// Empty input and repeated ids are invalid input.
    pub fn submit_requests(&self, items: &[(RequestId, Version)]) -> Result<SubmitBatch> {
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
        let judge_all = || -> Result<Vec<std::result::Result<Request, SubmitRefusal>>> {
            items
                .iter()
                .map(|(id, v)| self.judge_submit(id, *v))
                .collect()
        };
        let judged = judge_all()?;
        if judged.iter().any(|j| j.is_err()) {
            return Ok(SubmitBatch::refused(items, judged));
        }
        let now = now_ms();
        let writes: Vec<_> = judged
            .iter()
            .zip(items)
            .map(|(j, (_, v))| {
                let cur = j.as_ref().expect("checked above");
                (
                    Self::todo_of(cur, now),
                    *v,
                    (ActionKind::Register, None, None),
                )
            })
            .collect();
        if self.store.update_requests_cas_all(&writes)? {
            return Ok(SubmitBatch {
                ok: true,
                results: items
                    .iter()
                    .map(|(id, _)| SubmitCheck::from_judgment(id, Ok(())))
                    .collect(),
                requests: writes.into_iter().map(|(r, _, _)| r).collect(),
                unreverted: vec![],
            });
        }
        // Something changed between the judgment and the write; nothing was
        // written. Report why, per item.
        let again = judge_all()?;
        if again.iter().any(|j| j.is_err()) {
            return Ok(SubmitBatch::refused(items, again));
        }
        Err(CoreError::Conflict(
            "requests were changed while submitting; nothing was changed".into(),
        ))
    }

    pub fn list_requests(&self, filter: &ListFilter) -> Result<Vec<RequestSummary>> {
        let mut rows: Vec<Request> = self
            .store
            .all_requests()?
            .into_iter()
            .filter(|r| filter.project.as_ref().is_none_or(|p| &r.project == p))
            .filter(|r| filter.kinds.is_empty() || filter.kinds.contains(&r.kind))
            .filter(|r| filter.tags.is_empty() || r.tags.iter().any(|t| filter.tags.contains(t)))
            .collect();
        match filter.sort {
            SortOrder::ProjectAsc => rows.sort_by(|a, b| {
                a.project
                    .cmp(&b.project)
                    .then(b.updated_ms.cmp(&a.updated_ms))
            }),
            SortOrder::ProjectDesc => rows.sort_by(|a, b| {
                b.project
                    .cmp(&a.project)
                    .then(b.updated_ms.cmp(&a.updated_ms))
            }),
            SortOrder::UpdatedDesc => rows.sort_by_key(|r| std::cmp::Reverse(r.updated_ms)),
            SortOrder::UpdatedAsc => rows.sort_by_key(|r| r.updated_ms),
        }
        rows.into_iter()
            .map(|r| {
                let current_step = self
                    .store
                    .steps(&r.id)?
                    .into_iter()
                    .find(|s| s.status == StepStatus::Active)
                    .map(|s| s.key);
                Ok(RequestSummary {
                    id: r.id,
                    version: r.version,
                    title: r.title,
                    project: r.project,
                    kind: r.kind,
                    tags: r.tags,
                    lane: r.lane,
                    current_step,
                    updated_ms: r.updated_ms,
                    change: r.change_ref,
                })
            })
            .collect()
    }

    /// Detail with merged history. External sources that cannot be read are
    /// listed in `missing_sources`; their absence is never shown as "0 entries".
    /// It reads no artifact of the request's change (`artifacts` is empty);
    /// [`Service::request_detail`] does.
    pub async fn get_request(&self, id: &RequestId) -> Result<RequestDetail> {
        Ok(self.read_detail(id).await?.0)
    }

    /// [`Service::get_request`], and for a request kept as a requirement its
    /// store and whether it was found in the requirement list of that store.
    async fn read_detail(
        &self,
        id: &RequestId,
    ) -> Result<(RequestDetail, Option<(String, requirement::Listing)>)> {
        // The request is read from its requirement (D4); binone's rows keyed
        // by the request's id (steps, waits, intakes, notes) are added as
        // they are. The history is bantou's only: no row of binone's record
        // of operations.
        let read = if self.boundaries.requirements.configured() {
            self.read_located(id).await
        } else {
            Err(CoreError::not_connected(ExternalService::OpenSpec))
        };
        // A request that is not there is not found; one that cannot be drawn
        // is answered with what binone keeps and the rows of what was not read.
        if let Err(e @ CoreError::NotFound(_)) = read {
            return Err(e);
        }
        let waits = self.store.waits(id)?;
        let mut history: Vec<HistoryEntry> = Vec::new();
        let mut missing = Vec::new();
        match self.boundaries.bantou.history(id).await {
            Ok(v) => history.extend(v.into_iter().map(|e| HistoryEntry {
                source: e.source,
                at_ms: e.at_ms,
                summary: e.summary,
            })),
            Err(e) => missing.push(missing_source(ExternalService::Bantou, &e)),
        }
        history.sort_by_key(|e| std::cmp::Reverse(e.at_ms));
        let (request, lane, listing) = match read {
            Ok((store, request, reason)) => {
                if let Some((reason, cause)) = reason {
                    missing.push(requirement::body_row(id, reason, cause.as_deref()));
                }
                let lane = Some(request.lane.clone());
                (request, lane, Some((store, requirement::Listing::Found)))
            }
            Err(e) => {
                missing.extend(requirement::undrawn_rows(&e));
                let listing = Some((String::new(), requirement::Listing::Unlistable(e)));
                (requirement::undrawn_request(id), None, listing)
            }
        };
        let detail = RequestDetail {
            lane,
            steps: self.store.steps(id)?,
            allowed_operations: allowed_operations(&request, &waits),
            waits,
            intakes: self.store.intakes(id)?,
            external_notes: self.store.external_notes(id)?,
            history,
            missing_sources: missing,
            content: ContentBackend::Requirement,
            artifacts: Vec::new(),
            request,
        };
        Ok((detail, listing))
    }

    /// The content of the artifact `artifact_ref` of a request: only
    /// `proposal` is offered; see [`Service::artifact_content`].
    pub async fn get_artifact(&self, id: &RequestId, artifact_ref: &str) -> Result<Artifact> {
        self.ensure_connected()?;
        self.artifact_content(id, artifact_ref).await
    }

    // ---- conversation id (kept by openspec-mcp, so external) -------------

    pub async fn register_conversation(&self, id: &RequestId, conversation_id: &str) -> Result<()> {
        self.load(id)?;
        if conversation_id.trim().is_empty() {
            return Err(CoreError::InvalidInput("conversation id is empty".into()));
        }
        self.boundaries
            .openspec
            .register_conversation(id, conversation_id)
            .await
    }

    pub async fn get_conversation(&self, id: &RequestId) -> Result<Option<String>> {
        self.load(id)?;
        self.boundaries.openspec.get_conversation(id).await
    }

    // ---- approval / question --------------------------------------------

    /// Apply an approval or revision instruction exactly once, against the
    /// current wait target and version. A stale or already decided target is a
    /// conflict.
    pub fn decide_approval(&self, input: DecideApproval) -> Result<Vec<Wait>> {
        let req = self.load(&input.request_id)?;
        self.ensure_allowed(&req, Operation::DecideApproval)?;
        let waits = self.store.waits(&req.id)?;
        let wait = waits
            .iter()
            .find(|w| {
                w.state == WaitState::Open
                    && matches!(&w.kind, WaitKind::Approval { proposal_ref, .. } if *proposal_ref == input.proposal_ref)
            })
            .ok_or_else(|| {
                CoreError::Conflict(format!(
                    "no pending approval for {} on request {}",
                    input.proposal_ref, req.id
                ))
            })?;
        if let WaitKind::Approval {
            proposal_version, ..
        } = &wait.kind
        {
            if *proposal_version != input.proposal_version {
                return Err(CoreError::Conflict(format!(
                    "proposal version {} is not the current one ({})",
                    input.proposal_version, proposal_version
                )));
            }
        }
        let (to, kind, note) = match &input.decision {
            Decision::Approve => (WaitState::Approved, ActionKind::Approve, None),
            Decision::Revise { instruction } => {
                if instruction.trim().is_empty() {
                    return Err(CoreError::InvalidInput(
                        "a revision needs an instruction".into(),
                    ));
                }
                (
                    WaitState::RevisionRequested,
                    ActionKind::Revise,
                    Some(instruction.clone()),
                )
            }
        };
        let applied = self.store.resolve_wait(
            wait.id,
            to,
            note.as_deref(),
            Some((
                &req.id,
                kind,
                Some(wait.step.clone()),
                note.clone().or_else(|| Some(input.proposal_ref.clone())),
            )),
            now_ms(),
        )?;
        if !applied {
            return Err(CoreError::Conflict(
                "the approval was already decided".into(),
            ));
        }
        self.store.waits(&req.id)
    }

    /// Return the answer to the asking session. When the receipt is unknown or
    /// the service is unavailable the question stays unanswered.
    pub async fn answer_question(&self, input: AnswerQuestion) -> Result<()> {
        let req = self.load(&input.request_id)?;
        let q = self
            .store
            .get_question(&input.question_id)?
            .filter(|q| q.request_id == req.id)
            .ok_or_else(|| CoreError::NotFound(format!("question {}", input.question_id)))?;
        if q.answer.is_some() {
            return Err(CoreError::Conflict("question already answered".into()));
        }
        if !q.choices.is_empty() && !q.choices.contains(&input.choice) {
            return Err(CoreError::InvalidInput(format!(
                "not an offered choice: {}",
                input.choice
            )));
        }
        if input.choice.trim().is_empty() {
            return Err(CoreError::InvalidInput("choice is empty".into()));
        }
        self.boundaries
            .bantou
            .reply(&req.id, &q.id, &input.choice)
            .await?;
        if !self.store.mark_answered(&q.id, &input.choice)? {
            return Err(CoreError::Conflict("question already answered".into()));
        }
        let now = now_ms();
        for w in self.store.waits(&req.id)? {
            if matches!(&w.kind, WaitKind::Answer { question_id } if *question_id == q.id) {
                self.store.resolve_wait(
                    w.id,
                    WaitState::Satisfied,
                    None,
                    Some((
                        &req.id,
                        ActionKind::Answer,
                        Some(q.step.clone()),
                        Some(input.choice.clone()),
                    )),
                    now,
                )?;
            }
        }
        Ok(())
    }

    // ---- notifications ---------------------------------------------------

    pub fn list_notifications(&self, limit: Option<u32>) -> Result<Vec<Notification>> {
        self.store.notifications(limit.unwrap_or(100).min(1000))
    }

    // ---- relay -------------------------------------------------------------

    /// Relay a memory-MCP call (not connected in this build).
    pub async fn relay_memory(
        &self,
        tool: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value> {
        if tool.trim().is_empty() {
            return Err(CoreError::InvalidInput("tool name is empty".into()));
        }
        self.boundaries.memory.call(tool, arguments).await
    }
}

fn dedup(mut tags: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    tags.retain(|t| !t.is_empty() && seen.insert(t.clone()));
    tags
}

fn missing_source(service: ExternalService, e: &CoreError) -> MissingSource {
    MissingSource {
        service,
        kind: e.kind(),
        detail: e.to_string(),
        item: None,
        reason: None,
        artifact: None,
    }
}
