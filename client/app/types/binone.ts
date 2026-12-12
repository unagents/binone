// Types of what the server returns, as the webview receives it.
//
// Two shapes meet here, and both are kept as the server sends them:
// - GraphQL objects (`Request`, `RequestSummary`) use camelCase field names;
// - values the server returns as JSON (`RequestDetail`, `SettingsView`, `Notification`, ...)
//   use snake_case, because they are the server's own serialized structs.
// Timestamps are milliseconds since the Unix epoch.

/** A lane is named by a string. The server's standard lanes are in `STANDARD_LANES`. The last one, `archived`, is shown as "archive" by the server's default label; only the name is kept here because it is used just to tell standard lanes from added ones. */
export type LaneName = string;

export const STANDARD_LANES = ["draft", "todo", "plan", "doing", "done", "archived"] as const;

export interface LaneDef {
  name: LaneName;
  label: string | null;
}

/** The editable settings. Replaced as a whole by `updateSettings`. */
export interface Settings {
  lanes: LaneDef[];
  kinds: string[];
  scheduler_interval_secs: number;
  bantou_endpoint: string | null;
  memory_endpoint: string | null;
}

/** The settings plus values that only the server's config file sets (read only here). */
export interface SettingsView {
  settings: Settings;
  allowed_ranges: string[];
  allowed_origins: string[];
  listen_port: number;
}

/** Where the content of a request (title, body, state) is kept: openspec-mcp requirements. A name this client does not know is shown as the server gives it. */
export type ContentBackend = "requirement";

export interface ServerInfo {
  version: string;
  contentBackend: ContentBackend | string;
  /** `false`: the place named by `contentBackend` cannot be used, so saving fails (it is not saved elsewhere). */
  contentSupported: boolean;
  /** The tools of openspec-mcp that are lacking (empty when supported). */
  contentMissingTools: string[];
  contentDetail: string | null;
}

/** One request. `version` is the version read; send it back when saving or submitting. */
export interface Request {
  id: string;
  version: number;
  title: string;
  /** `null` when the body cannot be read (`bodyMissing`). Never an empty text standing in for it. */
  body: string | null;
  /** The body lives in openspec-mcp, which has no way to read it. Do not show it as empty, do not send it back. */
  bodyMissing: boolean;
  project: string;
  kind: string;
  tags: string[];
  protocol: string | null;
  change: string | null;
  lane: LaneName;
  updatedMs: number;
}

/** A row of the request list. `lane` is the real lane: folding hidden lanes is the client's job. */
export interface RequestSummary {
  id: string;
  /** The version read: send it back as the `version` of the check and the batch. */
  version: number;
  title: string;
  project: string;
  kind: string;
  tags: string[];
  lane: LaneName;
  currentStep: string | null;
  updatedMs: number;
  change: string | null;
}

/** A row of requestLanes: project names come from list.store; no kind, tags, protocol or body. */
export interface RequestLaneRow {
  id: string;
  /** Store names from openspec-mcp list, displayed as project names. */
  project: string;
  version: number;
  title: string | null;
  lane: LaneName;
  updatedMs: number;
  change: string | null;
}

/**
 * Why a draft cannot become a todo. `message` is the server's sentence; `missing` is for `incomplete`.
 * The last four come only from a failed batch of requirements kept in openspec-mcp: `content_update_failed`
 * is the draft whose update failed (a cause); `rolled_back`, `rollback_failed` and `not_attempted` are
 * what happened to the others (never a cause).
 */
export type SubmitCode =
  | "not_found"
  | "not_draft"
  | "version_conflict"
  | "incomplete"
  | "content_update_failed"
  | "rolled_back"
  | "rollback_failed"
  | "not_attempted";

/** The dry run of draft -> todo. A refusal is data (`ok: false`), not an error. */
export interface SubmitCheck {
  id: string;
  ok: boolean;
  code: SubmitCode | null;
  /** The fields still missing (`title`, `project`, `protocol`), only for `incomplete`. */
  missing: string[];
  message: string;
}

/** The batch: all pass and all become todo in one step, or nothing is written (`results` say why). */
export interface SubmitBatch {
  ok: boolean;
  /** One per item, in the order sent. */
  results: SubmitCheck[];
  /** The requests as they are now; only when `ok`. */
  requests: Request[];
  /** Ids that stayed `open` in openspec-mcp (binone has them as drafts) after a failed batch. Normally empty. */
  unreverted?: string[];
}

export type OrderBy = "UPDATED_DESC" | "UPDATED_ASC" | "PROJECT_ASC" | "PROJECT_DESC";

/** Within `kinds` and within `tags` the match is OR; the server ANDs the fields. */
export interface RequestFilter {
  project?: string | null;
  kinds?: string[] | null;
  tags?: string[] | null;
  orderBy?: OrderBy | null;
}

/**
 * What `saveDraft` takes. No `id` creates; `id` with `version` updates (a stale version conflicts).
 * `title` and `body` left out mean "not changed": a body that was not read is never sent as an empty one.
 */
export interface DraftInput {
  id?: string | null;
  version?: number | null;
  title?: string;
  body?: string;
  project?: string;
  kind?: string;
  tags?: string[];
  protocol?: string | null;
  change?: string | null;
}

/** The server's own request record inside `RequestDetail` (snake_case, `change_ref`). */
export interface RequestRecord {
  id: string;
  /**
   * `null` in all of the fields below that are nullable when the server could not draw the request (no
   * openspec-mcp to read it from): never an empty value standing in for them.
   */
  title: string | null;
  project: string | null;
  kind: string | null;
  tags: string[] | null;
  protocol: string | null;
  change_ref: string | null;
  lane: LaneName | null;
  /** `null` when `body_missing`. */
  body: string | null;
  body_missing?: boolean;
  version: number | null;
  /** Only an older server sends it; it is not shown. */
  created_ms?: number;
  updated_ms: number;
}

export type StepStatus = "pending" | "active" | "done";

export interface Step {
  request_id: string;
  key: string;
  position: number;
  artifact: string | null;
  completion: string | null;
  status: StepStatus;
}

export type WaitKind =
  | { type: "time"; due_ms: number }
  | { type: "approval"; proposal_ref: string; proposal_version: number }
  | { type: "answer"; question_id: string };

export type WaitState = "open" | "approved" | "revision_requested" | "satisfied";

export interface Wait {
  id: number;
  request_id: string;
  step: string;
  run_no: number;
  kind: WaitKind;
  state: WaitState;
  note: string | null;
  created_ms: number;
}

export type IntakeState = "claimed" | "accepted" | "unknown" | "completed";

/** Whether work handed to bantou was accepted. `unknown` is never resent by the server. */
export interface Intake {
  request_id: string;
  step: string;
  run_no: number;
  state: IntakeState;
  detail: string | null;
  updated_ms: number;
}

/** What the request allows right now. */
export type AllowedOperation = "save_draft" | "submit_request" | "decide_approval" | "answer_question" | "delete_request";

/** What `deleteRequest` answers with. `localRowsCleared: false` still means the request is gone. */
export interface DeleteRequestResult {
  id: string;
  title: string;
  change: string | null;
  localRowsCleared: boolean;
}

/** One schema (protocol) `protocols` returns, as openspec-mcp's `schemas` lists it. `name` is the value of a request's protocol. */
export interface ProtocolSchema {
  name: string;
  description: string | null;
  artifacts: string[];
  source: string | null;
}

/** One row of `requestOperations`: the operations the server allows on a request. */
export interface RequestOperations {
  id: string;
  allowedOperations: string[];
}

export interface HistoryEntry {
  /** `bantou` or `openspec`. An older server may also send `binone`; it is not shown. */
  source: string;
  at_ms: number;
  summary: string;
}

export type ExternalServiceName = "bantou" | "open_spec" | "memory";
export type ServerErrorKind =
  | "invalid_input"
  | "not_found"
  | "conflict"
  | "external_unavailable"
  | "external_outcome_unknown"
  | "internal";

/** Information that could not be read. Never show it as "empty". */
export interface MissingSource {
  /**
   * What of the request could not be read, when the server says: `body`, or `artifact` (the generic mark of an
   * artifact row; which artifact is in `artifact`, when the server knows it).
   */
  item?: string | null;
  /**
   * The artifact's name, only on an `artifact` row, and only when the row is about one artifact (e.g. one whose
   * capability could not be taken out). The row for `status` that could not be read has none. Rows of other items have none.
   */
  artifact?: string | null;
  service: ExternalServiceName;
  kind: ServerErrorKind;
  detail: string;
  /**
   * Why the item could not be read. On the `body` item: `change_not_set`, `show_unsupported`, `not_found` or
   * `unavailable`. On an `artifact` row: `unavailable` (openspec-mcp not reached) or `unreadable`
   * (openspec-mcp answered, but it could not be read). Absent, or a value not known here, is shown with `detail`.
   */
  reason?: string | null;
}

export interface ExternalNote {
  request_id: string;
  service: string;
  kind: string;
  detail: string;
  first_ms: number;
  last_ms: number;
  checks: number;
}

export interface RequestDetail {
  request: RequestRecord;
  /** `null`: the request could not be drawn (its title, state, change, version and managed items are `null` too). */
  lane: LaneName | null;
  steps: Step[];
  waits: Wait[];
  intakes: Intake[];
  allowed_operations: AllowedOperation[];
  /** Newest first. */
  history: HistoryEntry[];
  missing_sources: MissingSource[];
  external_notes: ExternalNote[];
  /**
   * Every artifact of the request's change in the order openspec-mcp's `status` lists them.
   * Absent from a server older than this field.
   */
  artifacts?: ArtifactEntry[];
}

/** The approval read from an artifact. `approved_at` is only there with `approved`, as written (`YYYY-MM-DD`). */
export type ArtifactApproval = { state: "approved"; approved_at: string } | { state: "none"; approved_at?: undefined };

/** One artifact of the request's change. */
export interface ArtifactEntry {
  /** The artifact's name in openspec-mcp. */
  name: string;
  /** Which document of the artifact, when the artifact is one file per capability. Absent otherwise. */
  capability?: string;
  /** openspec-mcp's word as it is (`done`, `ready`, `blocked`, or a word not known here). */
  status: string;
  /** `true` only when `status` is `done` (the file is there; not "complete", not "approved"). */
  present: boolean;
  approval: ArtifactApproval;
}

/** The content of an artifact: the document after its frontmatter, unchanged. */
export interface Artifact {
  artifact_ref: string;
  content: string;
}

export interface Notification {
  id: number;
  source_session: string | null;
  summary: string;
  request_id: string | null;
  question_id: string | null;
  at_ms: number;
}

/** The decision on a proposal. A decision on an old `proposalVersion` is a conflict. */
export type Decision = { type: "approve" } | { type: "revise"; instruction: string };

export interface AgentMcpConfig {
  path: string;
  transport: string;
  port: number;
  auth: string;
}
