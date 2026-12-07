// Deleting a saved request: the words of the confirmation, the reason of a failure, and the
// phases of the confirmation dialog as pure functions (RequestDeleteModal.vue only draws them).
import { describeApiError, type ApiError } from "~/utils/api/errors";

/** What the confirmation shows about the request. `lane` is the server's `list.status`. */
export interface DeleteTarget {
  id: string;
  title: string;
  change: string | null;
  lane: string;
}

/** The lines of the confirmation: the title, that it cannot be undone, and that the change goes too. */
export function deleteConfirmation(target: DeleteTarget): { title: string; warning: string; changeNote: string | null } {
  const change = target.change?.trim() ? target.change : null;
  // A todo has a change that is made with it; a request with a change always loses it.
  const changeNote = change ? `change『${change}』も一緒に消えます。` : target.lane === "todo" ? "この依頼の change も一緒に消えます。" : null;
  return { title: target.title, warning: "この操作は元に戻せません。", changeNote };
}

/** The reason of a failed deletion in Japanese; the server's own text is added separately by the screen. */
export function describeDeleteError(error: Pick<ApiError, "kind" | "reason" | "detail" | "missing">): string {
  switch (error.reason) {
    case "not_deletable":
      return "todo より先に進んでいるため削除できません。";
    case "change_shared":
      return "同じ change に別の依頼が紐づいており、一緒に消えてしまうため削除しませんでした。";
    case "multiple_stores":
      return "複数の store に属しているため削除しませんでした。";
    case "delete_failed":
      return "openspec-mcp が削除に失敗しました。一部だけ消えている場合があります。一覧を読み直して確かめてください。";
    case "outcome_unknown":
      return "消えたか分かりません。自動では送り直しません。一覧を読み直して確かめてください。";
    case "unsupported_by_openspec_mcp":
      return describeApiError(error.kind, "", error).title;
  }
  switch (error.kind) {
    case "not_found":
      return "既に消えています。一覧を読み直します。";
    case "outcome_unknown":
      return "消えたか分かりません。自動では送り直しません。一覧を読み直して確かめてください。";
    case "external_unavailable":
      return "openspec-mcp に届かないため、何も消していません。";
    case "unsupported":
      return "サーバーが未対応です。";
    default:
      return describeApiError(error.kind, "", error).title;
  }
}

/** After these the list is read again (the request may be gone, or half gone). */
export function shouldSettle(error: Pick<ApiError, "kind" | "reason">): boolean {
  return error.kind === "not_found" || error.kind === "outcome_unknown" || error.reason === "outcome_unknown" || error.reason === "delete_failed";
}

/** What a screen does with an answer: `leave` (the request is gone: go to the list), `reload` (it may be gone or half gone: read again), `none`. */
export type AfterDelete = "leave" | "reload" | "none";

/** `not_found` means it is already gone (leave); an unknown or partial outcome is read again; other failures change nothing. */
export function afterDelete(result: { type: "succeeded" } | { type: "failed"; error: Pick<ApiError, "kind" | "reason"> }): AfterDelete {
  if (result.type === "succeeded") return "leave";
  const { error } = result;
  if (error.kind === "not_found" && !error.reason) return "leave";
  return shouldSettle(error) ? "reload" : "none";
}

export type DeletePhase =
  | { phase: "confirm" }
  | { phase: "sending" }
  | { phase: "failed"; message: string; detail: string; settle: boolean; after: AfterDelete };

export const DELETE_CONFIRM: DeletePhase = { phase: "confirm" };

/** When the dialog is closed after a failure that found the request already gone, the screen leaves for the list. */
export function leavesOnClose(state: DeletePhase): boolean {
  return state.phase === "failed" && state.after === "leave";
}

/** The dialog may be closed unless a deletion is on its way. */
export function canCloseDelete(state: DeletePhase): boolean {
  return state.phase !== "sending";
}

/** The delete button works only in the confirm phase (and again after a failure is read). */
export function canSendDelete(state: DeletePhase): boolean {
  return state.phase === "confirm";
}

export type DeleteEvent = { type: "confirm" } | { type: "succeeded" } | { type: "failed"; error: ApiError };

export type DeleteStep = { state: DeletePhase; send: boolean; emit: "deleted" | null };

/** One step of the dialog. `send` is true exactly when `deleteRequest` is to be called. */
export function stepDelete(state: DeletePhase, event: DeleteEvent): DeleteStep {
  if (event.type === "confirm") {
    return state.phase === "confirm" ? { state: { phase: "sending" }, send: true, emit: null } : { state, send: false, emit: null };
  }
  if (state.phase !== "sending") return { state, send: false, emit: null };
  if (event.type === "succeeded") return { state: DELETE_CONFIRM, send: false, emit: "deleted" };
  const { error } = event;
  return {
    state: { phase: "failed", message: describeDeleteError(error), detail: error.detail, settle: shouldSettle(error), after: afterDelete(event) },
    send: false,
    emit: null,
  };
}

/** The operation the server names when it lets a request be deleted. */
export const DELETE_OPERATION = "delete_request";

/** What a screen keeps of `requestOperations`: the ids to show the button for, and whether the server lacks it. */
export interface DeletableState {
  ids: ReadonlySet<string>;
  unsupported: boolean;
}

export const NOT_DELETABLE: DeletableState = { ids: new Set(), unsupported: false };

/** Only the server's answer decides: a request is deletable when `delete_request` is among its operations. */
export function deletableFromRows(rows: readonly { id: string; allowedOperations: readonly string[] }[]): DeletableState {
  return { ids: new Set(rows.filter((row) => row.allowedOperations.includes(DELETE_OPERATION)).map((row) => row.id)), unsupported: false };
}

/** A failed read shows no button; an old server (`unsupported`) also gets the notice. The screen itself goes on. */
export function deletableFromError(error: Pick<ApiError, "kind">): DeletableState {
  return { ids: new Set(), unsupported: error.kind === "unsupported" };
}
