//! Domain types: request, step, wait, intake (work acceptance), user action.

use serde::{Deserialize, Serialize};

macro_rules! string_id {
    ($(#[$m:meta])* $name:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);
        impl $name {
            pub fn new(v: impl Into<String>) -> Self { $name(v.into()) }
            pub fn as_str(&self) -> &str { &self.0 }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) }
        }
    };
}

string_id!(
    /// Stable request identifier.
    RequestId
);
string_id!(
    /// Identifier of a question raised by a working session.
    QuestionId
);

impl RequestId {
    pub fn generate() -> Self {
        RequestId(format!("req_{}", uuid::Uuid::new_v4().simple()))
    }
}

/// Optimistic-lock version of a request. Starts at 1; +1 on every change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Version(pub i64);

/// A lane name. Lanes are extendable by settings, so this is a string newtype,
/// not an enum. The six standard lanes are provided as constants.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Lane(pub String);

impl Lane {
    pub const DRAFT: &'static str = "draft";
    pub const TODO: &'static str = "todo";
    pub const PREPARE: &'static str = "prepare";
    pub const DOING: &'static str = "doing";
    pub const DONE: &'static str = "done";
    pub const ARCHIVE: &'static str = "archive";
    pub const STANDARD: [&'static str; 6] = [
        Self::DRAFT,
        Self::TODO,
        Self::PREPARE,
        Self::DOING,
        Self::DONE,
        Self::ARCHIVE,
    ];

    pub fn new(v: impl Into<String>) -> Self {
        Lane(v.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn is(&self, name: &str) -> bool {
        self.0 == name
    }
}

impl std::fmt::Display for Lane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A lane definition in settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneDef {
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
}

/// Step key used before the protocol's first step is known (openspec-mcp is
/// the owner of step definitions and is not connected yet).
pub const FIRST_STEP: &str = "@first";

/// A request (依頼). `body` is Markdown, stored as is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: RequestId,
    pub title: String,
    pub project: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub protocol: Option<String>,
    pub change_ref: Option<String>,
    pub lane: Lane,
    pub body: String,
    pub version: Version,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// `true` when the content lives in openspec-mcp and its body cannot be
    /// read: `body` is then empty and must not be shown as an empty body.
    #[serde(default)]
    pub body_missing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Pending,
    Active,
    Done,
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            StepStatus::Pending => "pending",
            StepStatus::Active => "active",
            StepStatus::Done => "done",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(StepStatus::Pending),
            "active" => Some(StepStatus::Active),
            "done" => Some(StepStatus::Done),
            _ => None,
        }
    }
}

/// A protocol (schema) step of a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub request_id: RequestId,
    pub key: String,
    pub position: i64,
    pub artifact: Option<String>,
    pub completion: Option<String>,
    pub status: StepStatus,
}

/// What a wait is waiting for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WaitKind {
    /// Wait until a date/time condition holds.
    Time { due_ms: i64 },
    /// Wait for approval of a specific proposal version.
    Approval {
        proposal_ref: String,
        proposal_version: i64,
    },
    /// Wait for the answer to a question.
    Answer { question_id: QuestionId },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitState {
    Open,
    Approved,
    /// A revision was requested; a re-proposal must be arranged.
    RevisionRequested,
    /// Condition met / answered / superseded.
    Satisfied,
}

impl WaitState {
    pub fn as_str(self) -> &'static str {
        match self {
            WaitState::Open => "open",
            WaitState::Approved => "approved",
            WaitState::RevisionRequested => "revision_requested",
            WaitState::Satisfied => "satisfied",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(WaitState::Open),
            "approved" => Some(WaitState::Approved),
            "revision_requested" => Some(WaitState::RevisionRequested),
            "satisfied" => Some(WaitState::Satisfied),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wait {
    pub id: i64,
    pub request_id: RequestId,
    pub step: String,
    /// Run number the wait belongs to (re-proposals get a new run).
    pub run_no: u32,
    pub kind: WaitKind,
    pub state: WaitState,
    pub note: Option<String>,
    pub created_ms: i64,
}

/// State of a unit of work handed to bantou (作業受付).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeState {
    /// Recorded before sending; exactly one handler may hold the claim.
    Claimed,
    /// The acceptance was confirmed.
    Accepted,
    /// Sent, but the response was lost. Never resend automatically.
    Unknown,
    /// Completion was confirmed.
    Completed,
}

impl IntakeState {
    pub fn as_str(self) -> &'static str {
        match self {
            IntakeState::Claimed => "claimed",
            IntakeState::Accepted => "accepted",
            IntakeState::Unknown => "unknown",
            IntakeState::Completed => "completed",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "claimed" => Some(IntakeState::Claimed),
            "accepted" => Some(IntakeState::Accepted),
            "unknown" => Some(IntakeState::Unknown),
            "completed" => Some(IntakeState::Completed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intake {
    pub request_id: RequestId,
    pub step: String,
    pub run_no: u32,
    pub state: IntakeState,
    pub detail: Option<String>,
    pub updated_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// draft -> todo registration.
    Register,
    Approve,
    Revise,
    Answer,
}

impl ActionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ActionKind::Register => "register",
            ActionKind::Approve => "approve",
            ActionKind::Revise => "revise",
            ActionKind::Answer => "answer",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "register" => Some(ActionKind::Register),
            "approve" => Some(ActionKind::Approve),
            "revise" => Some(ActionKind::Revise),
            "answer" => Some(ActionKind::Answer),
            _ => None,
        }
    }
}

/// A recorded user operation (利用者の操作の記録).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAction {
    pub id: i64,
    pub request_id: RequestId,
    pub step: Option<String>,
    pub kind: ActionKind,
    pub detail: Option<String>,
    pub at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: QuestionId,
    pub request_id: RequestId,
    pub step: String,
    pub text: String,
    pub choices: Vec<String>,
    pub answer: Option<String>,
    pub created_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: i64,
    pub source_session: Option<String>,
    pub summary: String,
    pub request_id: Option<RequestId>,
    pub question_id: Option<QuestionId>,
    pub at_ms: i64,
}

/// Record that an external service could not be used for a request, kept once
/// per (request, service, kind) so repeated cycles do not pile up records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalNote {
    pub request_id: RequestId,
    pub service: String,
    pub kind: String,
    pub detail: String,
    pub first_ms: i64,
    pub last_ms: i64,
    pub checks: i64,
}

pub fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
