//! Where the content of a request (title, body, state, change) is kept, and
//! the provisional rules that go with it.
//!
//! PROVISIONAL DECISIONS: every rule that the design documents have not
//! settled yet (D-6, D-12, D-13, D-14) is in this one file, so that a
//! different decision is a change here and not a search through the service:
//!
//! - D-6  store id of a request: [`store_for`] (the project name; a draft with
//!   no project uses the configured default store).
//! - D-12 managed fields (project, kind, tags, protocol), lane and binone's
//!   version are kept in SQLite, tied to the requirement id
//!   (`request_content`); not in the requirement.
//! - D-13 requirement `status`: [`STATUS_DRAFT`] while the request is a
//!   draft, [`STATUS_OPEN`] from todo on ([`status_for_lane`]); a requirement
//!   that only openspec-mcp has gets its lane from the status
//!   ([`lane_for_status`]).
//! - D-14 version conflicts are detected with binone's own version only;
//!   changes made to a requirement by other tools are not detected.
//! - Making a todo does not create a change and does not write a change name
//!   into the requirement ([`WRITE_CHANGE_ON_TODO`]); a requirement without a
//!   change is reported as such (`change` is null).
//! - The body of a saved requirement cannot be read (openspec-mcp has no tool
//!   for it) and binone keeps no copy: [`BODY_ITEM`] is reported as a source
//!   that could not be read.

use crate::model::Lane;

/// Which implementation keeps the content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContentBackend {
    /// binone's own SQLite (no openspec-mcp endpoint in the configuration).
    Sqlite,
    /// requirement documents of openspec-mcp.
    Requirement,
}

impl ContentBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            ContentBackend::Sqlite => "sqlite",
            ContentBackend::Requirement => "requirement",
        }
    }
}

/// Which implementation is in effect, for the settings / server info.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ContentInfo {
    pub backend: ContentBackend,
    /// `true` when saving can work: always for `sqlite`; for `requirement`
    /// when openspec-mcp offers `create`, `update` and the new `list`.
    pub supported: bool,
    /// What the connected openspec-mcp lacks (empty when `supported`, or when
    /// it could not be asked: then `detail` says so).
    pub missing_tools: Vec<String>,
    pub detail: Option<String>,
}

/// `steps` of a requirement of a draft (`status` before openspec-mcp 5.0.0).
pub const STATUS_DRAFT: &str = "draft";
/// `steps` of a requirement from todo on.
pub const STATUS_OPEN: &str = "open";
/// A todo does not write a change into the requirement (change creation is
/// not part of making a todo yet).
pub const WRITE_CHANGE_ON_TODO: bool = false;
/// Name of the item that cannot be read from openspec-mcp.
pub const BODY_ITEM: &str = "body";
/// The `item` of a row of `missing_sources` for an artifact of the request's
/// change whose presence could not be read; the row's `artifact` names which.
pub const ARTIFACT_ITEM: &str = "artifact";
/// Items read from `list`.
pub const LIST_ITEMS: &str = "title, steps, change";

/// D-6: the store id of a request is its project's name; no project = the
/// configured default store.
pub fn store_for(project: &str, default_store: &str) -> String {
    let p = project.trim();
    if p.is_empty() {
        default_store.to_string()
    } else {
        p.to_string()
    }
}

/// D-13: the requirement `status` for a lane.
pub fn status_for_lane(lane: &str) -> &'static str {
    if lane == Lane::DRAFT {
        STATUS_DRAFT
    } else {
        STATUS_OPEN
    }
}

/// D-13: the lane of a requirement binone has no row for.
pub fn lane_for_status(status: Option<&str>) -> Lane {
    match status {
        Some(STATUS_DRAFT) => Lane::new(Lane::DRAFT),
        _ => Lane::new(Lane::TODO),
    }
}

/// The stores to look in for requirements: the registered projects, then the
/// default store (each once, in that order).
pub fn stores_to_list(projects: &[String], default_store: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in projects.iter().map(String::as_str).chain([default_store]) {
        if !s.is_empty() && !out.iter().any(|o| o == s) {
            out.push(s.to_string());
        }
    }
    out
}
