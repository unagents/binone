// The request screens' pure parts: the draft form, what the list shows, what the status shows.
// Nothing here talks to the server; the screens call these and the API separately.
import type { ApiError } from "~/utils/api/errors";
import type { Artifact, ArtifactEntry, DraftInput, HistoryEntry, LaneDef, MissingSource, Request, RequestDetail, ServerInfo, Step } from "~/types/binone";

/** The editable fields of a draft, as the form holds them. */
export interface DraftForm {
  title: string;
  body: string;
  project: string;
  kind: string;
  tags: string[];
  protocol: string;
}

/** The request as read: the form's starting point, the version to send back and the `change`. */
export interface DraftBase {
  id: string;
  version: number;
  /** Not editable here; sent back unchanged so saving does not blank what the agent set. */
  change: string | null;
  /**
   * The saved body could not be read, and this screen has not written one since: the form's body
   * is not the saved one, so it is never sent (an empty text would replace the saved body).
   */
  bodyUnreadable?: boolean;
}

/** The body could not be read (`body` is `null`, or the server says `bodyMissing`). */
export function isBodyUnreadable(request: Pick<Request, "body" | "bodyMissing">): boolean {
  return request.body === null || request.bodyMissing === true;
}

/** The same for the status screen's record (snake_case), whose missing source also names the item. */
export function isDetailBodyUnreadable(detail: Pick<RequestDetail, "request" | "missing_sources">): boolean {
  return (
    detail.request.body === null ||
    detail.request.body_missing === true ||
    detail.missing_sources.some((s) => s.item === "body")
  );
}

/** What is shown in place of a body that cannot be read, when no reason is known (not an empty body). */
export const BODY_UNREADABLE_TEXT = "本文を取り出せません（openspec-mcp に本文を読む口がありません）";

const BODY_REASON_TEXT: Record<string, string> = {
  change_not_set: "change が未記入のため、openspec-mcp から本文を読めません",
  show_unsupported: "接続先の openspec-mcp が、本文を読む操作（show）に未対応です",
  not_found: "openspec-mcp に、この依頼の本文が見つかりません",
  unavailable: "openspec-mcp に届かないため、本文を読めません",
};

/** The sentence for a reason the server gives on a missing source; `undefined` for none or one not known here. */
export function missingReasonText(reason: string | null | undefined): string | undefined {
  return reason ? BODY_REASON_TEXT[reason] : undefined;
}

/**
 * The sentence for a body that cannot be read, by the reason the server gives on the `body` item of
 * `missing_sources`. No reason, or one not known here: "本文を取り出せません" with the server's `detail`
 * (the old sentence when there is no `detail` either).
 */
export function describeBodyUnreadable(sources: readonly MissingSource[] | null | undefined): string {
  const source = (sources ?? []).find((s) => s.item === "body");
  const known = missingReasonText(source?.reason);
  if (known) return known;
  const detail = source?.detail?.trim();
  return detail ? `本文を取り出せません（${detail}）` : BODY_UNREADABLE_TEXT;
}

/** The words for an item of the managed ones (protocol, project, kind, tags) that could not be read. */
export const MANAGED_UNREADABLE_TEXT = "読めません";

/**
 * The sentence of the edit screen for a body that cannot be read: the body's sentence, and that the managed items
 * (protocol, project, kind, tags) are not readable either (they are read from the same text).
 */
export function describeEditUnreadable(sources: readonly MissingSource[] | null | undefined): string {
  return `${describeBodyUnreadable(sources)}。protocol・プロジェクト・種別・タグも読めません`;
}

/**
 * The edit screen when the request cannot be opened (`request` failed): says that it cannot be opened and why
 * (not reached, not found, other). Editing does not start (`canStartEditing`).
 */
export function describeOpenFailure(error: Pick<ApiError, "kind" | "detail">): { title: string; reason: string } {
  const reason =
    error.kind === "not_found"
      ? "見つかりません（消された可能性があります）"
      : ["external_unavailable", "unreachable", "not_connected", "outcome_unknown"].includes(error.kind)
        ? "届きません"
        : "読み出しに失敗しました";
  const detail = error.detail?.trim();
  return { title: "この依頼を開けません", reason: detail ? `${reason}（${detail}）` : reason };
}

/** Editing starts only when the request was opened. */
export function canStartEditing(loadError: unknown): boolean {
  return !loadError;
}

/** What one of the managed items shows on the status screen: the value, an empty one, or "not readable". */
export type ManagedItem = { kind: "value"; text: string } | { kind: "empty"; text: string } | { kind: "unreadable"; text: string };

export interface ManagedView {
  protocol: ManagedItem;
  project: ManagedItem;
  kindItem: ManagedItem;
  tags: ManagedItem[];
  tagsUnreadable: boolean;
}

/**
 * The managed items of the status screen. When the body could not be read (a `body` row in the missing sources,
 * or no body), or the server gave the item as `null` (the request could not be drawn), they are "読めません", never
 * empty. A request that was read but has no frontmatter has them empty (`—`, `未設定` for the protocol).
 */
export function managedView(detail: Pick<RequestDetail, "request" | "missing_sources">): ManagedView {
  const r = detail.request;
  // `title: null` is how the server marks a request it could not draw: all of its items are null then (a protocol
  // of null alone only says that none is set).
  const unreadable = isDetailBodyUnreadable(detail) || r.title === null;
  const bad: ManagedItem = { kind: "unreadable", text: MANAGED_UNREADABLE_TEXT };
  const text = (v: string | null | undefined, empty: string): ManagedItem => {
    if (unreadable) return bad;
    return v === "" || v === null || v === undefined ? { kind: "empty", text: empty } : { kind: "value", text: v };
  };
  const tagsUnreadable = unreadable || !Array.isArray(r.tags);
  return {
    protocol: text(r.protocol, "未設定"),
    project: text(r.project, "—"),
    kindItem: text(r.kind, "—"),
    tags: tagsUnreadable ? [] : (r.tags ?? []).map((t) => ({ kind: "value" as const, text: t })),
    tagsUnreadable,
  };
}

/** `null` is a title that could not be read; an empty one is a requirement without a title (`（無題）`). */
export function titleState(title: string | null | undefined): "unreadable" | "untitled" | "titled" {
  if (title === null || title === undefined) return "unreadable";
  return title === "" ? "untitled" : "titled";
}

/** The lane to show on the status screen: none when the server gave none (`null`). */
export function laneShown(detail: Pick<RequestDetail, "lane">): string | null {
  return detail.lane ?? null;
}

/** The history without the `binone` rows that a server older than this change still sends. */
export function visibleHistory(history: readonly HistoryEntry[]): HistoryEntry[] {
  return history.filter((h) => h.source !== "binone");
}

export function emptyForm(project = ""): DraftForm {
  return { title: "", body: "", project, kind: "", tags: [], protocol: "" };
}

export function formFromRequest(request: Request): DraftForm {
  return {
    title: request.title,
    body: request.body ?? "",
    project: request.project,
    kind: request.kind,
    tags: [...request.tags],
    protocol: request.protocol ?? "",
  };
}

/** Tags are trimmed, empty ones dropped, repeats kept once in first-seen order. */
export function normalizeTags(tags: readonly string[]): string[] {
  const seen: string[] = [];
  for (const tag of tags) {
    const trimmed = tag.trim();
    if (trimmed !== "" && !seen.includes(trimmed)) seen.push(trimmed);
  }
  return seen;
}

/** Adds the typed tag to `tags` (unchanged when it is empty or already there). */
export function addTag(tags: readonly string[], typed: string): string[] {
  return normalizeTags([...tags, typed]);
}

/**
 * What `saveDraft` takes. A new request has no `base`; an update sends the version it read, so a
 * request that moved on in between is a conflict rather than being overwritten silently.
 *
 * The server reads a field that is left out as "not changed", and an empty value as "clear it"
 * (`""` for the texts and the protocol, `[]` for the tags; `null` is "not changed" too). So an
 * update sends only the items that changed since `saved`: an item the user emptied goes as an
 * empty value, an item not touched is left out (so it is not wiped by an empty form value). The
 * change name is not edited here and is not sent on an update. A body that could not be read is
 * never sent, and a blank title is not sent. Without `saved` every item that may be sent is sent.
 */
export function toDraftInput(form: DraftForm, base: DraftBase | null, versionOverride?: number, saved?: DraftForm): DraftInput {
  const protocol = form.protocol.trim();
  if (!base) {
    return {
      title: form.title,
      body: form.body,
      project: form.project,
      kind: form.kind,
      tags: normalizeTags(form.tags),
      // A new request starts without one: nothing to clear.
      protocol: protocol === "" ? null : protocol,
    };
  }
  const input: DraftInput = { id: base.id, version: versionOverride ?? base.version };
  if (form.title.trim() !== "" && (!saved || form.title !== saved.title)) input.title = form.title;
  if (!base.bodyUnreadable && (!saved || form.body !== saved.body)) input.body = form.body;
  if (!saved || form.project !== saved.project) input.project = form.project;
  if (!saved || form.kind !== saved.kind) input.kind = form.kind;
  if (!saved || JSON.stringify(normalizeTags(form.tags)) !== JSON.stringify(normalizeTags(saved.tags))) input.tags = normalizeTags(form.tags);
  if (!saved || protocol !== saved.protocol.trim()) input.protocol = protocol;
  return input;
}

/**
 * What the screen holds after a save succeeded. The answer to a save with an item left out does
 * not carry that item (title empty, body missing), so the item left out keeps what the screen had.
 */
export function afterSave(
  form: DraftForm,
  saved: DraftForm,
  input: DraftInput,
  result: Request,
  previous: DraftBase | null,
): { form: DraftForm; saved: DraftForm; base: DraftBase } {
  const fromServer = formFromRequest(result);
  const titleSent = input.title !== undefined;
  const bodySent = input.body !== undefined;
  const nextSaved: DraftForm = {
    ...fromServer,
    title: titleSent ? input.title ?? "" : saved.title,
    body: bodySent ? input.body ?? "" : saved.body,
  };
  return {
    // What the user typed in an item that was not sent stays on screen (and stays "changed").
    form: { ...nextSaved, title: titleSent ? nextSaved.title : form.title, body: bodySent ? nextSaved.body : form.body },
    saved: nextSaved,
    base: {
      id: result.id,
      version: result.version,
      change: result.change,
      // Unreadable stays so unless this save wrote a body (the answer says "missing" when it sent none,
      // also for a body this screen knows, so the answer is not what decides).
      bodyUnreadable: bodySent ? false : (previous?.bodyUnreadable ?? false),
    },
  };
}

export function baseFromRequest(request: Request): DraftBase {
  return { id: request.id, version: request.version, change: request.change, bodyUnreadable: isBodyUnreadable(request) };
}

/**
 * One save: builds what is sent, sends it once and returns what the screen holds afterwards. It
 * does not try again; a failure (an unknown outcome included) is thrown to the caller as it is.
 */
export async function saveOnce(
  send: (input: DraftInput) => Promise<Request>,
  form: DraftForm,
  base: DraftBase | null,
  saved: DraftForm,
  versionOverride?: number,
): Promise<{ request: Request; form: DraftForm; saved: DraftForm; base: DraftBase }> {
  const input = toDraftInput(form, base, versionOverride, saved);
  const request = await send(input);
  return { request, ...afterSave(form, saved, input, request, base) };
}

export function sameForm(a: DraftForm, b: DraftForm): boolean {
  return (
    a.title === b.title &&
    a.body === b.body &&
    a.project === b.project &&
    a.kind === b.kind &&
    a.protocol === b.protocol &&
    JSON.stringify(normalizeTags(a.tags)) === JSON.stringify(normalizeTags(b.tags))
  );
}

/** What must be filled before a draft becomes a todo. The server checks again. */
export function submitProblems(form: DraftForm, base: Pick<DraftBase, "bodyUnreadable"> | null = null): string[] {
  const problems: string[] = [];
  if (form.title.trim() === "") problems.push("タイトルを入れてください");
  if (form.project.trim() === "") problems.push("プロジェクトを選んでください");
  // A body that cannot be read is not known to be empty; the server judges it.
  if (!base?.bodyUnreadable && form.body.trim() === "") problems.push("本文を入れてください");
  return problems;
}

/** The lane as the user reads it: the configured label when there is one, else the name. */
export function laneText(lane: string, lanes: readonly LaneDef[] | null | undefined): string {
  const def = lanes?.find((l) => l.name === lane);
  return def?.label && def.label !== "" ? def.label : lane;
}

const LANE_COLORS: Record<string, "neutral" | "info" | "warning" | "primary" | "success"> = {
  draft: "neutral",
  todo: "info",
  plan: "warning",
  doing: "primary",
  done: "success",
  archive: "neutral",
};

export function laneColor(lane: string) {
  return LANE_COLORS[lane] ?? "neutral";
}

/** "5 分前" / "3 時間前" / "2 日前"; older than a week: the date. */
export function relativeTime(ms: number, now: number): string {
  const diff = Math.max(0, now - ms);
  const minute = 60_000;
  if (diff < minute) return "たった今";
  if (diff < 60 * minute) return `${Math.floor(diff / minute)} 分前`;
  if (diff < 24 * 60 * minute) return `${Math.floor(diff / (60 * minute))} 時間前`;
  if (diff < 7 * 24 * 60 * minute) return `${Math.floor(diff / (24 * 60 * minute))} 日前`;
  return formatDateTime(ms);
}

export function formatDateTime(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

const SERVICE_NAMES: Record<string, string> = { bantou: "bantou", open_spec: "openspec", memory: "memory" };

/**
 * Sources the server could not read. They are shown by name and cause, never as an empty
 * history: "nothing happened" and "could not look" are different. When the server gives a reason
 * known here, the cause is the same sentence the body's place shows (`describeBodyUnreadable`), so
 * the two never disagree; without one, the cause is told from the kind of the failure.
 */
export function describeMissingSource(source: MissingSource): { name: string; reason: string; detail: string } {
  // An artifact row: the same sentence as the artifact area, which already carries the detail.
  if (source.item === ARTIFACT_ITEM) {
    const service = SERVICE_NAMES[source.service] ?? source.service;
    return { name: source.artifact ? `${service}（${source.artifact}）` : service, reason: describeArtifactUnreadable(source), detail: "" };
  }
  // The reasons are the body's: on another item (the title...) they would say the body is unreadable.
  const reason =
    (source.item === "body" ? missingReasonText(source.reason) : undefined) ??
    (source.kind === "external_unavailable"
      ? "未接続（届きません）"
      : source.kind === "invalid_input" || source.kind === "not_found"
        ? "未対応（サーバーがこの情報を返せません）"
        : source.kind === "external_outcome_unknown"
          ? "結果が分かりません"
          : "読み出しに失敗しました");
  return { name: SERVICE_NAMES[source.service] ?? source.service, reason, detail: source.detail };
}

const SOURCE_NAMES: Record<string, string> = { binone: "binone", bantou: "bantou", openspec: "openspec" };

export function historySourceName(entry: HistoryEntry): string {
  return SOURCE_NAMES[entry.source] ?? entry.source;
}

/** Newest first, whatever order the server sent (a stable sort on the time). */
export function newestFirst(history: readonly HistoryEntry[]): HistoryEntry[] {
  return history
    .map((entry, index) => ({ entry, index }))
    .sort((a, b) => b.entry.at_ms - a.entry.at_ms || a.index - b.index)
    .map(({ entry }) => entry);
}

/** The step the request is at: the first active one, else the first pending one; none if there are no steps. */
export function currentStep(steps: readonly Step[]): Step | null {
  const ordered = [...steps].sort((a, b) => a.position - b.position);
  return ordered.find((s) => s.status === "active") ?? ordered.find((s) => s.status === "pending") ?? null;
}

export function stepStatusText(status: Step["status"]): string {
  return status === "done" ? "完了" : status === "active" ? "進行中" : "これから";
}

/** The server allows editing as a draft only while it says so. */
export function canEditDraft(detail: Pick<RequestDetail, "allowed_operations">): boolean {
  return detail.allowed_operations.includes("save_draft");
}

/** The generic mark of an artifact row in `missing_sources`; which artifact is in the row's `artifact`, when it has one. */
export const ARTIFACT_ITEM = "artifact";

/**
 * The rows of `missing_sources` of the artifacts, named or not. Only those warn in the artifact area: a row of
 * the body or of another item says nothing about the artifacts.
 */
export function missingArtifactSources(sources: readonly MissingSource[]): MissingSource[] {
  return sources.filter((s) => s.item === ARTIFACT_ITEM);
}

/**
 * Why an artifact could not be read, as one sentence (D5). `null`: the server sent no `artifacts` at all. A row:
 * by its reason (`unavailable`: openspec-mcp not reached; `unreadable`: it answered but it could not be read),
 * with the row's detail as it is. A row with no name (the status could not be read) says "成果物" (all of them).
 * The same sentence is used in the artifact area and in the list at the top.
 */
export function describeArtifactUnreadable(source: MissingSource | null): string {
  if (!source) return "サーバーが成果物の情報を返していません（この版のサーバーは成果物を読みません）";
  const name = source.artifact || "成果物";
  const object = source.artifact ? `${name} を` : "成果物を";
  const head =
    source.reason === "unavailable"
      ? `openspec-mcp に届かないため、${object}読めません`
      : source.reason === "unreadable"
        ? `openspec-mcp は答えましたが、${object}読めませんでした`
        : `${object}読めません`;
  const detail = source.detail?.trim();
  return detail ? `${head}（${detail}）` : head;
}

/** Whether the frame and the card show an approval: only with the state approved and a day, as written. */
export type ApprovalShown = { shown: true; approvedAt: string } | { shown: false };

export function approvalShown(entry: Pick<ArtifactEntry, "approval"> | null | undefined): ApprovalShown {
  const approval = entry?.approval;
  if (approval?.state === "approved" && typeof approval.approved_at === "string" && approval.approved_at !== "") {
    return { shown: true, approvedAt: approval.approved_at };
  }
  return { shown: false };
}

/** A document that is there (frame and card): its name, its capability when it has one, and whether an approval is shown. No status word. */
export interface AreaDocument {
  name: string;
  capability?: string;
  approval: ApprovalShown;
}

/** An artifact not there yet, with openspec-mcp's status word as it is. */
export interface AreaAbsent {
  name: string;
  capability?: string;
  status: string;
}

/**
 * What the artifact area shows, decided at once from the whole `artifacts` (D8):
 * - `noField`: the server sent no `artifacts` at all (a server older than that field); nothing else is shown.
 * - `documents`: the entries that are there, in the order of the answer.
 * - `absent`: the entries not there yet, with their words, in the order of the answer.
 * - `unreadable`: the rows of the artifacts that could not be read, named or not (shown even with documents).
 * - `unset`: no entry, no row, and the request has no change.
 * - `empty`: no entry, no row, and the request has a change (no artifact yet).
 */
export interface ArtifactArea {
  noField: boolean;
  documents: AreaDocument[];
  absent: AreaAbsent[];
  unreadable: MissingSource[];
  unset: boolean;
  empty: boolean;
}

function withCapability<T extends object>(base: T, capability: string | undefined): T & { capability?: string } {
  return capability ? { ...base, capability } : base;
}

/** The artifact area by the reading order of D8: from the whole `artifacts`. */
export function artifactArea(detail: Pick<RequestDetail, "request" | "missing_sources" | "artifacts">): ArtifactArea {
  const none: ArtifactArea = { noField: false, documents: [], absent: [], unreadable: [], unset: false, empty: false };
  if (!Array.isArray(detail.artifacts)) return { ...none, noField: true };
  const unreadable = missingArtifactSources(detail.missing_sources ?? []);
  const documents: AreaDocument[] = [];
  const absent: AreaAbsent[] = [];
  for (const entry of detail.artifacts) {
    if (entry.present) documents.push(withCapability({ name: entry.name, approval: approvalShown(entry) }, entry.capability));
    else absent.push(withCapability({ name: entry.name, status: entry.status }, entry.capability));
  }
  const any = documents.length > 0 || absent.length > 0 || unreadable.length > 0;
  return { ...none, documents, absent, unreadable, unset: !any && !detail.request.change_ref, empty: !any && !!detail.request.change_ref };
}

/** One item of the list of the artifacts' states: the name, the capability when there is one, and the word as it is. */
export interface StatusItem {
  name: string;
  capability?: string;
  status: string;
}

/** The list of the artifacts' states (D7): one item per entry of `artifacts`, the word as openspec-mcp gave it. */
export function statusList(detail: Pick<RequestDetail, "request" | "artifacts">): StatusItem[] {
  if (!Array.isArray(detail.artifacts) || !detail.request.change_ref) return [];
  return detail.artifacts.map((e) => withCapability({ name: e.name, status: e.status }, e.capability));
}

/**
 * Where a save goes, in a short line for the edge of the edit screen. `null` when the server did
 * not say (an older server has no such field): then nothing is claimed.
 */
export function describeSaveTarget(info: Partial<ServerInfo> | null): string | null {
  if (!info || typeof info.contentBackend !== "string") return null;
  if (info.contentBackend === "requirement") {
    if (info.contentSupported === false) {
      const missing = info.contentMissingTools ?? [];
      // No tool is lacking: the server gives its own reason (e.g. no openspec-mcp to connect to). Show it as given.
      const detail = info.contentDetail?.trim();
      const why = missing.length ? `（欠けているツール: ${missing.join("、")}）` : detail ? `（${detail}）` : "";
      return `保存先: requirement（openspec-mcp）— 未対応のため保存できません${why}`;
    }
    return "保存先: requirement（openspec-mcp）";
  }
  // A server older than this change may still say `sqlite`: show the name it gives, nothing more is claimed.
  return `保存先: ${info.contentBackend}`;
}

/**
 * What the preview shows, from the state of fetching an artifact's content: still fetching, the content, or a
 * failure. An empty text is a failure (could not be read), never empty content.
 */
export type PreviewView = { kind: "loading" } | { kind: "content"; text: string } | { kind: "failed"; error: unknown };

export function previewView(state: { pending: boolean; data: Pick<Artifact, "content"> | null | undefined; error: unknown }): PreviewView {
  if (state.pending) return { kind: "loading" };
  if (state.error) return { kind: "failed", error: state.error };
  const text = state.data?.content;
  if (typeof text === "string" && text.trim() !== "") return { kind: "content", text };
  return { kind: "failed", error: new Error("中身を読めませんでした（空の答えが返りました）") };
}

/** The words of a shown approval, one place for the frame and the card (the day as the server wrote it). */
export function approvalText(approvedAt: string): string {
  return `承認済み（承認日 ${approvedAt}）`;
}
