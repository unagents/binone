import { describe, expect, it } from "vitest";
import {
  DELETE_CONFIRM,
  canCloseDelete,
  afterDelete,
  canSendDelete,
  leavesOnClose,
  deleteConfirmation,
  describeDeleteError,
  shouldSettle,
  stepDelete,
} from "../app/utils/requestDelete";
import { API_ERROR_KINDS, type ApiError } from "../app/utils/api/errors";

const err = (kind: ApiError["kind"], reason?: string): ApiError => ({ kind, detail: "server text", ...(reason ? { reason } : {}) });

describe("the confirmation", () => {
  it("shows the title and that it cannot be undone", () => {
    const c = deleteConfirmation({ id: "r1", title: "ログイン画面", change: null, lane: "draft" });
    expect(c.title).toBe("ログイン画面");
    expect(c.warning).toContain("元に戻せません");
    expect(c.changeNote).toBeNull();
  });
  it("names the change that goes with it", () => {
    const c = deleteConfirmation({ id: "r1", title: "t", change: "add-login", lane: "todo" });
    expect(c.changeNote).toContain("change『add-login』も一緒に消えます");
  });
  it("says the change goes for a todo even when its name is not known", () => {
    expect(deleteConfirmation({ id: "r1", title: "t", change: null, lane: "todo" }).changeNote).toContain("change");
  });
});

describe("the reason of a failure", () => {
  it("is the Japanese text of the design for each reason", () => {
    expect(describeDeleteError(err("conflict", "not_deletable"))).toBe("todo より先に進んでいるため削除できません。");
    expect(describeDeleteError(err("conflict", "change_shared"))).toContain("同じ change に別の依頼");
    expect(describeDeleteError(err("conflict", "multiple_stores"))).toContain("複数の store");
    expect(describeDeleteError(err("external_unavailable", "delete_failed"))).toContain("一部だけ消えている場合があります");
    expect(describeDeleteError(err("not_found"))).toBe("既に消えています。一覧を読み直します。");
    expect(describeDeleteError(err("outcome_unknown", "outcome_unknown"))).toContain("自動では送り直しません");
    expect(describeDeleteError(err("outcome_unknown"))).toContain("消えたか分かりません");
    expect(describeDeleteError(err("external_unavailable"))).toBe("openspec-mcp に届かないため、何も消していません。");
    expect(describeDeleteError(err("unsupported"))).toBe("サーバーが未対応です。");
    expect(describeDeleteError(err("external_unavailable", "unsupported_by_openspec_mcp"))).toContain("openspec-mcp が未対応");
  });
  it("has a text for every kind", () => {
    for (const kind of API_ERROR_KINDS) expect(describeDeleteError(err(kind)).length).toBeGreaterThan(0);
  });
  it("asks for the list to be read again only when the request may be gone", () => {
    expect(shouldSettle(err("not_found"))).toBe(true);
    expect(shouldSettle(err("outcome_unknown", "outcome_unknown"))).toBe(true);
    expect(shouldSettle(err("external_unavailable", "delete_failed"))).toBe(true);
    expect(shouldSettle(err("conflict", "not_deletable"))).toBe(false);
    expect(shouldSettle(err("external_unavailable"))).toBe(false);
  });
});

describe("the dialog's phases", () => {
  it("sends nothing until the user confirms, and then exactly once", () => {
    expect(canSendDelete(DELETE_CONFIRM)).toBe(true);
    const sent = stepDelete(DELETE_CONFIRM, { type: "confirm" });
    expect(sent).toEqual({ state: { phase: "sending" }, send: true, emit: null });
    // pressing again while it is on its way sends nothing
    const again = stepDelete(sent.state, { type: "confirm" });
    expect(again.send).toBe(false);
    expect(again.state.phase).toBe("sending");
  });
  it("cannot be closed or pressed again while sending", () => {
    expect(canCloseDelete({ phase: "sending" })).toBe(false);
    expect(canSendDelete({ phase: "sending" })).toBe(false);
    expect(canCloseDelete(DELETE_CONFIRM)).toBe(true);
  });
  it("emits deleted on success", () => {
    expect(stepDelete({ phase: "sending" }, { type: "succeeded" }).emit).toBe("deleted");
  });
  it("shows the reason and the server text on failure, stays open, and does not resend", () => {
    const step = stepDelete({ phase: "sending" }, { type: "failed", error: err("conflict", "not_deletable") });
    expect(step.send).toBe(false);
    expect(step.emit).toBeNull();
    expect(step.state).toEqual({ phase: "failed", message: "todo より先に進んでいるため削除できません。", detail: "server text", settle: false, after: "none" });
    expect(canCloseDelete(step.state)).toBe(true);
    // a failed dialog does not send again by itself, nor by a stray confirm
    expect(stepDelete(step.state, { type: "confirm" }).send).toBe(false);
  });
  it("ignores an answer that arrives when nothing is being sent", () => {
    expect(stepDelete(DELETE_CONFIRM, { type: "succeeded" })).toEqual({ state: DELETE_CONFIRM, send: false, emit: null });
  });
});

describe("what a screen does after each answer", () => {
  it("leaves for the list on success and on 'already gone', reads again when the outcome is unknown or partial, and does nothing otherwise", () => {
    expect(afterDelete({ type: "succeeded" })).toBe("leave");
    expect(afterDelete({ type: "failed", error: err("not_found") })).toBe("leave");
    expect(afterDelete({ type: "failed", error: err("outcome_unknown") })).toBe("reload");
    expect(afterDelete({ type: "failed", error: err("conflict", "outcome_unknown") })).toBe("reload");
    expect(afterDelete({ type: "failed", error: err("conflict", "delete_failed") })).toBe("reload");
    expect(afterDelete({ type: "failed", error: err("conflict", "not_deletable") })).toBe("none");
    expect(afterDelete({ type: "failed", error: err("external_unavailable") })).toBe("none");
  });
  it("leaves when the dialog is closed after not_found, and not after an unknown outcome", () => {
    const sending = stepDelete(DELETE_CONFIRM, { type: "confirm" }).state;
    const gone = stepDelete(sending, { type: "failed", error: err("not_found") });
    expect(gone.state).toMatchObject({ phase: "failed", settle: true, after: "leave" });
    expect(leavesOnClose(gone.state)).toBe(true);
    const unknown = stepDelete(sending, { type: "failed", error: err("outcome_unknown") });
    expect(leavesOnClose(unknown.state)).toBe(false);
    expect(leavesOnClose(stepDelete(sending, { type: "failed", error: err("conflict", "delete_failed") }).state)).toBe(false);
    expect(leavesOnClose(DELETE_CONFIRM)).toBe(false);
  });
  it("shows an empty title as the confirmation's fallback wording (see the modal)", () => {
    expect(deleteConfirmation({ id: "r1", title: "", change: null, lane: "draft" }).title).toBe("");
  });
});
