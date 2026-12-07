import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createSampleServer } from "../app/utils/api/sample";
import { deletableFromError, deletableFromRows } from "../app/utils/requestDelete";

// No tool here mounts a page, so the wiring of the three screens is read from their source (as in
// updateScreen.test.ts); the phases of the dialog are run in requestDelete.test.ts, and the
// server's answers are played by the sample server.
const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const swimlane = read("../app/pages/swimlane.vue");
const detail = read("../app/pages/requests/[id].vue");
const edit = read("../app/pages/requests/new.vue");
const list = read("../app/pages/requests/index.vue");
const modal = read("../app/components/RequestDeleteModal.vue");

const call = (server: ReturnType<typeof createSampleServer>, op: string, args?: unknown) => server("api_call", { op, args });
type Ops = { id: string; allowedOperations: string[] }[];

describe("which requests get a button (specs: server の答えに従う削除のボタン)", () => {
  it("shows it only for what the server's answer allows, and never decides from the lane", () => {
    const state = deletableFromRows([
      { id: "a", allowedOperations: ["delete_request"] },
      { id: "b", allowedOperations: [] },
      { id: "c", allowedOperations: ["save_draft"] },
    ]);
    expect([...state.ids]).toEqual(["a"]);
    // a read that failed shows no button; only an old server adds the notice
    expect(deletableFromError({ kind: "unsupported" })).toEqual({ ids: new Set(), unsupported: true });
    expect(deletableFromError({ kind: "unreachable" })).toEqual({ ids: new Set(), unsupported: false });
  });
  it("gives the sample server's draft and todo cards the permission and the others not", async () => {
    const server = createSampleServer();
    const rows = (await call(server, "requestOperations", { ids: null })) as Ops;
    const requests = (await call(server, "requests", {})) as { id: string; lane: string }[];
    for (const r of requests) {
      const allowed = rows.find((row) => row.id === r.id)?.allowedOperations ?? [];
      expect(allowed.includes("delete_request"), `${r.id} ${r.lane}`).toBe(r.lane === "draft" || r.lane === "todo");
    }
  });
  it("answers only for the ids asked", async () => {
    const rows = (await call(createSampleServer(), "requestOperations", { ids: ["req_4"] })) as Ops;
    expect(rows.map((r) => r.id)).toEqual(["req_4"]);
  });
  it("is read apart from the screens' own data, so its failure stops nothing", () => {
    for (const page of [swimlane, detail, edit]) expect(page).toContain("useDeletable()");
    expect(read("../app/composables/useDeletable.ts")).toMatch(/catch \(error\) \{\s*next = deletableFromError/);
    expect(swimlane).not.toMatch(/useScreenData\([^)]*requestOperations/);
  });
  it("puts the button where the specs say, behind the server's answer", () => {
    expect(swimlane).toMatch(/v-if="canDelete\(item\.id\)"/);
    expect(swimlane).toContain('@click.stop="askDelete(item)"');
    expect(detail).toMatch(/v-if="detail && canDelete\(id\)"/);
    // the edit screen: an existing (saved) request only
    expect(edit).toMatch(/v-if="base && canDelete\(base\.id\)"/);
    // no bulk deletion on the swimlane's selection bar, and nothing on the list
    expect(swimlane).not.toMatch(/selection-delete|deleteRequest\(.*selected/);
    expect(list).not.toMatch(/delete|削除/i);
  });
  it("says the server is unsupported when it lacks the query, and the screens go on", () => {
    for (const page of [swimlane, detail, edit]) expect(page).toMatch(/<UnsupportedNotice v-if="deleteUnsupported[^"]*" what="依頼の削除" \/>/);
  });
});

describe("what happens after the answer", () => {
  it("reads the board again on the swimlane and moves to /requests on the other two", () => {
    expect(swimlane).toMatch(/function deleted\(\) \{[^}]*refresh\(\)/);
    expect(swimlane).toContain('@settled="refresh"');
    expect(detail).toMatch(/function deleted\(\) \{[^}]*navigateTo\("\/requests"\)/);
    expect(edit).toMatch(/function deleted\(\) \{[^}]*navigateTo\("\/requests"\)/);
  });
  it("leaves for /requests when the dialog is closed after 'already gone', on the two screens of one request", () => {
    expect(detail).toMatch(/@gone="deleted"/);
    expect(edit).toMatch(/@gone="deleted"/);
    expect(swimlane).toContain('@gone="deleting = null"');
    expect(modal).toContain("leavesOnClose(state.value)");
    expect(modal).toContain('emit("gone")');
  });
  it("shows （題名なし） for a request whose title is null", () => {
    expect(detail).toContain('title: d.request.title ?? ""');
    expect(modal).toContain('confirmation.title || "（題名なし）"');
  });
  it("removes the request from the sample server's lists, for good", async () => {
    const server = createSampleServer();
    const before = (await call(server, "requests", {})) as { id: string }[];
    const done = (await call(server, "deleteRequest", { id: "req_4" })) as { id: string; localRowsCleared: boolean };
    expect(done).toMatchObject({ id: "req_4", localRowsCleared: true });
    const after = (await call(server, "requests", {})) as { id: string }[];
    expect(after.map((r) => r.id)).toEqual(before.map((r) => r.id).filter((id) => id !== "req_4"));
    expect(((await call(server, "requestLanes")) as { id: string }[]).some((r) => r.id === "req_4")).toBe(false);
  });
  it("refuses a request that went on, and leaves it", async () => {
    const server = createSampleServer();
    await expect(call(server, "deleteRequest", { id: "req_1" })).rejects.toMatchObject({ kind: "conflict", reason: "not_deletable" });
    expect(((await call(server, "requests", {})) as { id: string }[]).some((r) => r.id === "req_1")).toBe(true);
  });
});

describe("the dialog's wiring", () => {
  it("calls deleteRequest only from confirm(), which asks the pure step first", () => {
    const calls = [...modal.matchAll(/api\.deleteRequest\(/g)];
    expect(calls).toHaveLength(1);
    const body = modal.slice(modal.indexOf("async function confirm()"));
    expect(body.indexOf('stepDelete(state.value, { type: "confirm" })')).toBeLessThan(body.indexOf("api.deleteRequest("));
    expect(body).toContain("if (!step.send) return;");
    // nothing sends on opening, and cancelling only closes
    expect(modal).not.toMatch(/onMounted|watchEffect/);
    expect(modal).toMatch(/data-testid="delete-cancel"[^>]*@click="open = false"/);
  });
  it("cannot be closed or pressed again while sending, and does not resend by itself", () => {
    expect(modal).toContain(':dismissible="canClose"');
    expect(modal).toContain(`:disabled="!canClose"`);
    expect(modal).toContain(':disabled="!canSendDelete(state)"');
    expect(modal).toContain("onBeforeRouteLeave(() => canCloseDelete(state.value))");
    expect(modal).not.toMatch(/retry|setTimeout|setInterval/);
  });
  it("tells the screen to read again after not-found, unknown outcome and delete_failed", () => {
    expect(modal).toContain("done.state.settle");
    expect(modal).toContain("emit(\"settled\")");
  });
});
