import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  addTag,
  approvalShown,
  artifactArea,
  canEditDraft,
  isDetailBodyUnreadable,
  describeArtifactUnreadable,
  previewView,
  currentStep,
  describeBodyUnreadable,
  describeEditUnreadable,
  describeOpenFailure,
  canStartEditing,
  laneShown,
  managedView,
  titleState,
  visibleHistory,
  describeMissingSource,
  missingReasonText,
  emptyForm,
  formFromRequest,
  laneText,
  missingArtifactSources,
  newestFirst,
  normalizeTags,
  relativeTime,
  sameForm,
  submitProblems,
  toDraftInput,
} from "../app/utils/requests";
import type { ArtifactEntry, Request, RequestDetail, Step } from "../app/types/binone";

const request: Request = {
  id: "req_1",
  version: 3,
  title: "t",
  body: "b",
  bodyMissing: false,
  project: "p",
  kind: "task",
  tags: ["x"],
  protocol: null,
  change: "chg",
  lane: "draft",
  updatedMs: 2,
};

describe("tags", () => {
  it("trims, drops empty and repeated", () => {
    expect(normalizeTags([" a ", "", "a", "b"])).toEqual(["a", "b"]);
    expect(addTag(["a"], " b ")).toEqual(["a", "b"]);
    expect(addTag(["a"], "a")).toEqual(["a"]);
    expect(addTag(["a"], "  ")).toEqual(["a"]);
  });
});

describe("toDraftInput", () => {
  it("creates without id or version", () => {
    const input = toDraftInput({ ...emptyForm("p"), title: "x" }, null);
    expect(input.id).toBeUndefined();
    expect(input.version).toBeUndefined();
    expect(input.protocol).toBeNull();
  });
  it("updates with the version read without writing the read-only change", () => {
    const base = { id: request.id, version: request.version, change: request.change };
    const input = toDraftInput(formFromRequest(request), base);
    expect(input).toMatchObject({ id: "req_1", version: 3, tags: ["x"] });
    expect(input).not.toHaveProperty("change");
  });
  it("overwrites with the version the user chose to take over", () => {
    const base = { id: "req_1", version: 3, change: null };
    expect(toDraftInput(formFromRequest(request), base, 5).version).toBe(5);
  });
});

describe("sameForm / submitProblems", () => {
  it("compares tags by their normalized form", () => {
    expect(sameForm({ ...emptyForm(), tags: ["a", "a"] }, { ...emptyForm(), tags: ["a"] })).toBe(true);
    expect(sameForm({ ...emptyForm(), title: "a" }, emptyForm())).toBe(false);
  });
  it("lists what is missing before todo", () => {
    expect(submitProblems(emptyForm())).toEqual(["タイトルを入れてください", "プロジェクトを選んでください", "本文を入れてください"]);
    expect(submitProblems({ title: "t", body: "b", project: "p", kind: "k", tags: [], protocol: "" })).toEqual([]);
  });
});

describe("optional request kind", () => {
  it("allows todo submission without a kind", () => {
    expect(submitProblems({ ...emptyForm("p"), title: "t", body: "b" })).toEqual([]);
  });
  it("includes an unselected kind when creating a draft", () => {
    expect(toDraftInput({ ...emptyForm("p"), title: "t", body: "b" }, null).kind).toBe("");
  });
  it("sends the selected kind when creating a draft", () => {
    expect(toDraftInput({ ...emptyForm("p"), title: "t", body: "b", kind: "task" }, null).kind).toBe("task");
  });
  it("preserves an existing request's kind when restoring its form", () => {
    expect(formFromRequest(request).kind).toBe("task");
    expect(formFromRequest({ ...request, kind: "" }).kind).toBe("");
  });
  it("still requires each other mandatory field without a kind", () => {
    const form = { ...emptyForm("p"), title: "t", body: "b" };
    expect(submitProblems({ ...form, title: "  " })).toEqual(["タイトルを入れてください"]);
    expect(submitProblems({ ...form, project: "  " })).toEqual(["プロジェクトを選んでください"]);
    expect(submitProblems({ ...form, body: "  " })).toEqual(["本文を入れてください"]);
  });
  it("leaves unreadable body validation to the server without skipping other fields", () => {
    const form = { ...emptyForm("p"), title: "t" };
    expect(submitProblems(form, { bodyUnreadable: true })).toEqual([]);
    expect(submitProblems(form, { bodyUnreadable: false })).toEqual(["本文を入れてください"]);
    expect(submitProblems({ ...form, title: "", project: "" }, { bodyUnreadable: true })).toEqual(["タイトルを入れてください", "プロジェクトを選んでください"]);
  });
});

describe("laneText", () => {
  it("uses the label when there is one", () => {
    expect(laneText("doing", [{ name: "doing", label: "作業中" }])).toBe("作業中");
    expect(laneText("doing", [{ name: "doing", label: null }])).toBe("doing");
    expect(laneText("x", null)).toBe("x");
  });
});

describe("relativeTime", () => {
  const now = 10 * 24 * 3_600_000;
  it("reads in minutes, hours and days", () => {
    expect(relativeTime(now - 10_000, now)).toBe("たった今");
    expect(relativeTime(now - 5 * 60_000, now)).toBe("5 分前");
    expect(relativeTime(now - 3 * 3_600_000, now)).toBe("3 時間前");
    expect(relativeTime(now - 2 * 24 * 3_600_000, now)).toBe("2 日前");
    expect(relativeTime(now - 8 * 24 * 3_600_000, now)).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/);
  });
});

describe("history and steps", () => {
  it("sorts newest first and keeps order for equal times", () => {
    const sorted = newestFirst([
      { source: "binone", at_ms: 1, summary: "a" },
      { source: "bantou", at_ms: 3, summary: "b" },
      { source: "bantou", at_ms: 3, summary: "c" },
    ]);
    expect(sorted.map((e) => e.summary)).toEqual(["b", "c", "a"]);
  });
  it("finds the current step", () => {
    const step = (key: string, position: number, status: Step["status"]): Step => ({ request_id: "r", key, position, artifact: null, completion: null, status });
    expect(currentStep([])).toBeNull();
    expect(currentStep([step("a", 0, "done"), step("c", 2, "pending"), step("b", 1, "active")])?.key).toBe("b");
    expect(currentStep([step("a", 0, "done"), step("b", 1, "pending")])?.key).toBe("b");
    expect(currentStep([step("a", 0, "done")])).toBeNull();
  });
});

describe("describeMissingSource", () => {
  it("names the service and why it is missing", () => {
    const d = describeMissingSource({ service: "open_spec", kind: "external_unavailable", detail: "x" });
    expect(d.name).toBe("openspec");
    expect(d.reason).toContain("未接続");
    expect(describeMissingSource({ service: "bantou", kind: "invalid_input", detail: "x" }).reason).toContain("未対応");
  });
});

describe("a missing source with a reason", () => {
  const reasons = ["change_not_set", "show_unsupported", "not_found", "unavailable"];

  it("says the same sentence in the list as in the body's place", () => {
    for (const reason of reasons) {
      const source = { item: "body", service: "open_spec", kind: "external_unavailable", detail: "x", reason } as const;
      const listed = describeMissingSource(source);
      expect(listed.reason).toBe(describeBodyUnreadable([source]));
      expect(listed.reason).toBe(missingReasonText(reason));
      expect(listed.reason).not.toContain("未接続");
      expect(listed.name).toBe("openspec");
      expect(listed.detail).toBe("x");
    }
    expect(missingReasonText("show_unsupported")).toContain("未対応");
  });

  it("does not give a body's reason to another item", () => {
    for (const item of ["title", "tags", undefined, null]) {
      const source = { item, service: "open_spec", kind: "external_unavailable", detail: "x", reason: "show_unsupported" } as const;
      expect(describeMissingSource(source).reason).toBe("未接続（届きません）");
    }
    const other = { item: "title", service: "bantou", kind: "internal", detail: "x", reason: "not_found" } as const;
    expect(describeMissingSource(other).reason).toBe("読み出しに失敗しました");
  });

  it("keeps the kind's wording without a reason, or with one not known here", () => {
    expect(missingReasonText(undefined)).toBeUndefined();
    expect(missingReasonText(null)).toBeUndefined();
    expect(missingReasonText("")).toBeUndefined();
    expect(missingReasonText("something_new")).toBeUndefined();
    const base = { item: "body", service: "open_spec", kind: "external_unavailable", detail: "x" } as const;
    expect(describeMissingSource(base).reason).toBe("未接続（届きません）");
    expect(describeMissingSource({ ...base, reason: null }).reason).toBe("未接続（届きません）");
    expect(describeMissingSource({ ...base, reason: "something_new" }).reason).toBe("未接続（届きません）");
    expect(describeMissingSource({ ...base, kind: "not_found" }).reason).toBe("未対応（サーバーがこの情報を返せません）");
    expect(describeMissingSource({ ...base, kind: "external_outcome_unknown" }).reason).toBe("結果が分かりません");
    expect(describeMissingSource({ ...base, kind: "internal" }).reason).toBe("読み出しに失敗しました");
  });
});

describe("missingArtifactSources", () => {
  it("keeps only the rows of the proposal, not every openspec row", () => {
    const sources = [
      { service: "bantou", kind: "external_unavailable", detail: "a" },
      { service: "open_spec", kind: "invalid_input", detail: "b" },
      { item: "body", service: "open_spec", kind: "external_unavailable", detail: "c", reason: "unavailable" },
      { item: "artifact", artifact: "proposal", service: "open_spec", kind: "external_unavailable", detail: "d", reason: "unavailable" },
    ] as const;
    expect(missingArtifactSources([...sources]).map((s) => s.detail)).toEqual(["d"]);
    expect(missingArtifactSources([...sources].slice(0, 3))).toEqual([]);
    expect(missingArtifactSources([])).toEqual([]);
  });
});

describe("artifactArea", () => {
  const request = { change_ref: "c-1" } as RequestDetail["request"];
  const row = { item: "artifact", artifact: "proposal", service: "open_spec", kind: "external_unavailable", detail: "down", reason: "unavailable" } as const;
  const entry = (over: Partial<ArtifactEntry> = {}): ArtifactEntry => ({ name: "proposal", status: "done", present: true, approval: { state: "none" }, ...over });
  const base = (over: Partial<RequestDetail> = {}) => ({ request, missing_sources: [], artifacts: [], ...over }) as Pick<RequestDetail, "request" | "missing_sources" | "artifacts">;

  it("1: no artifacts in the answer is unreadable without a row, even with a row", () => {
    expect(artifactArea({ request, missing_sources: [] })).toEqual({ kind: "unreadable", name: "proposal", source: null });
    expect(artifactArea({ request, missing_sources: [row] }).kind).toBe("unreadable");
    expect((artifactArea({ request, missing_sources: [row] }) as { source: unknown }).source).toBeNull();
  });

  it("2: the proposal's row is unreadable with the row as the source, over a present proposal", () => {
    const area = artifactArea(base({ missing_sources: [row], artifacts: [entry()] }));
    expect(area).toEqual({ kind: "unreadable", name: "proposal", source: row });
  });

  it("a row with the generic mark of another artifact is not the proposal's row", () => {
    const other = { ...row, artifact: "other" };
    expect(artifactArea(base({ missing_sources: [other], artifacts: [entry()] })).kind).toBe("present");
    const body = { ...row, item: "body", artifact: undefined };
    expect(artifactArea(base({ missing_sources: [body], artifacts: [entry()] })).kind).toBe("present");
  });

  it("3: a present proposal is present whatever the approval, without the status word", () => {
    const area = artifactArea(base({ artifacts: [entry()] }));
    expect(area).toEqual({ kind: "present", name: "proposal", approval: { shown: false } });
    expect(JSON.stringify(area)).not.toContain("done");
    expect(artifactArea(base({ request: { change_ref: null } as RequestDetail["request"], artifacts: [entry()] })).kind).toBe("present");
  });

  it("shows the approval only when approved with a day, as written", () => {
    const approved = artifactArea(base({ artifacts: [entry({ approval: { state: "approved", approved_at: "2026-12-01" } })] }));
    expect(approved).toEqual({ kind: "present", name: "proposal", approval: { shown: true, approvedAt: "2026-12-01" } });
    expect(JSON.stringify(approved)).not.toContain("done");
    const noDay = { state: "approved" } as unknown as ArtifactEntry["approval"];
    expect(approvalShown(entry({ approval: noDay }))).toEqual({ shown: false });
    expect(approvalShown(entry({ approval: { state: "none" } }))).toEqual({ shown: false });
    expect(approvalShown({} as ArtifactEntry)).toEqual({ shown: false });
  });

  it("4: no change is unset", () => {
    expect(artifactArea(base({ request: { change_ref: null } as RequestDetail["request"] })).kind).toBe("unset");
    expect(artifactArea(base({ request: { change_ref: "" } as RequestDetail["request"] })).kind).toBe("unset");
  });

  it("5: otherwise absent, with the status word as it is, or none without the proposal", () => {
    for (const status of ["ready", "blocked", "something_new"]) {
      expect(artifactArea(base({ artifacts: [entry({ status, present: false })] }))).toEqual({ kind: "absent", name: "proposal", status });
    }
    expect(artifactArea(base())).toEqual({ kind: "absent", name: "proposal", status: null });
  });
});

describe("an artifact that cannot be read", () => {
  const row = { item: "artifact", artifact: "proposal", service: "open_spec", kind: "external_unavailable", detail: "connection refused", reason: "unavailable" } as const;

  it("says openspec-mcp is not reached for unavailable, with the detail as it is", () => {
    const text = describeArtifactUnreadable(row);
    expect(text).toContain("届かない");
    expect(text).toContain("proposal");
    expect(text).toContain("connection refused");
  });

  it("says openspec-mcp answered but it could not be read for unreadable, never that it is not reached", () => {
    const refused = { ...row, kind: "invalid_input", reason: "unreadable", detail: "change 'c-9' not found" } as const;
    const text = describeArtifactUnreadable(refused);
    expect(text).toContain("答えましたが");
    expect(text).not.toContain("届かない");
    expect(text).toContain("change 'c-9' not found");
  });

  it("says the server sent no artifacts when there is no row", () => {
    expect(describeArtifactUnreadable(null)).toContain("サーバーが成果物の情報を返していません");
  });

  it("gives the same sentence in the list at the top, and names the proposal", () => {
    for (const reason of ["unavailable", "unreadable"]) {
      const source = { ...row, reason };
      const listed = describeMissingSource(source);
      expect(listed.reason).toBe(describeArtifactUnreadable(source));
      expect(`${listed.name} ${listed.reason}`).toContain("proposal");
    }
  });

  it("does not warn in the artifact area for a body row only", () => {
    const body = { item: "body", service: "open_spec", kind: "external_unavailable", detail: "x", reason: "unavailable" } as const;
    expect(missingArtifactSources([body])).toEqual([]);
    const area = artifactArea({ request: { change_ref: "c-1" } as RequestDetail["request"], missing_sources: [body], artifacts: [] });
    expect(area.kind).toBe("absent");
  });
});

describe("previewView", () => {
  it("is loading while fetching, with no content", () => {
    expect(previewView({ pending: true, data: null, error: null })).toEqual({ kind: "loading" });
  });

  it("is a failure with the cause when the fetch failed, with no content", () => {
    const error = new Error("unreadable");
    const view = previewView({ pending: false, data: null, error });
    expect(view).toEqual({ kind: "failed", error });
    expect("text" in view).toBe(false);
  });

  it("is the content, unchanged, when a text came", () => {
    const text = "# Why\n\n本文\n";
    expect(previewView({ pending: false, data: { content: text }, error: null })).toEqual({ kind: "content", text });
  });

  it("is never content for an empty text", () => {
    expect(previewView({ pending: false, data: { content: "" }, error: null }).kind).toBe("failed");
    expect(previewView({ pending: false, data: { content: "  \n" }, error: null }).kind).toBe("failed");
  });
});

const record = { id: "r", title: "t", project: "p", kind: "task", tags: ["x"], protocol: "spec", change_ref: null, lane: "todo" as const, body: "b", version: 3, updated_ms: 2 };
const detailOf = (over: Partial<RequestDetail> = {}, req: Partial<RequestDetail["request"]> = {}): RequestDetail => ({
  request: { ...record, ...req },
  lane: "todo",
  steps: [],
  waits: [],
  intakes: [],
  allowed_operations: [],
  history: [],
  missing_sources: [],
  external_notes: [],
  ...over,
});
const bodyRow = { item: "body", service: "open_spec" as const, kind: "external_unavailable" as const, detail: "x", reason: "unavailable" };

describe("the managed items of the status screen", () => {
  it("show the values read", () => {
    const v = managedView(detailOf());
    expect([v.project.text, v.kindItem.text, v.protocol.text]).toEqual(["p", "task", "spec"]);
    expect(v.tags.map((t) => t.text)).toEqual(["x"]);
  });
  it("say 読めません, not empty, when a row of the body is among the missing sources", () => {
    const v = managedView(detailOf({ missing_sources: [bodyRow] }, { project: "", kind: "", tags: [], protocol: null, body: null }));
    for (const item of [v.project, v.kindItem, v.protocol]) expect(item).toEqual({ kind: "unreadable", text: "読めません" });
    expect(v.tagsUnreadable).toBe(true);
  });
  it("are empty when the request was read but has no frontmatter", () => {
    const v = managedView(detailOf({}, { project: "", kind: "", tags: [], protocol: null }));
    expect(v.project.kind).toBe("empty");
    expect(v.protocol).toEqual({ kind: "empty", text: "未設定" });
    expect(v.tagsUnreadable).toBe(false);
    expect(v.tags).toEqual([]);
  });
  it("are 読めません, and nothing throws, when the server gave them as null (the request could not be drawn)", () => {
    const d = detailOf({ lane: null }, { title: null, project: null, kind: null, tags: null, protocol: null, change_ref: null, lane: null, version: null });
    const v = managedView(d);
    expect(v.project.kind).toBe("unreadable");
    expect(v.tagsUnreadable).toBe(true);
    expect(laneShown(d)).toBeNull();
  });
});

describe("the lane and the history of the status screen", () => {
  it("shows no lane when the lane is null, and the lane when it is given", () => {
    expect(laneShown(detailOf({ lane: null }))).toBeNull();
    expect(laneShown(detailOf())).toBe("todo");
  });
  it("leaves out the rows of source binone that an older server sends", () => {
    const rows = [
      { source: "binone", at_ms: 3, summary: "登録" },
      { source: "bantou", at_ms: 2, summary: "a" },
      { source: "openspec", at_ms: 1, summary: "b" },
    ];
    expect(visibleHistory(rows).map((h) => h.source)).toEqual(["bantou", "openspec"]);
  });
});

describe("the edit screen", () => {
  it("says the managed items cannot be read either when the body cannot", () => {
    const text = describeEditUnreadable([{ ...bodyRow, reason: "change_not_set" }]);
    expect(text).toContain("change が未記入");
    expect(text).toContain("protocol・プロジェクト・種別・タグも読めません");
  });
  it("says it cannot open the request and why, and does not start editing", () => {
    expect(describeOpenFailure({ kind: "not_found", detail: "no such request" })).toEqual({ title: "この依頼を開けません", reason: "見つかりません（消された可能性があります）（no such request）" });
    expect(describeOpenFailure({ kind: "external_unavailable", detail: "" }).reason).toBe("届きません");
    expect(describeOpenFailure({ kind: "unreachable", detail: "" }).reason).toBe("届きません");
    expect(canStartEditing({ kind: "not_found", detail: "x" })).toBe(false);
    expect(canStartEditing(null)).toBe(true);
  });
});

describe("the title of the status screen", () => {
  it("is unreadable only when it is null, and 無題 when it is empty", () => {
    expect(titleState(null)).toBe("unreadable");
    expect(titleState("")).toBe("untitled");
    expect(titleState("t")).toBe("titled");
  });
});

describe("laneText for the plan lane", () => {
  it("shows the configured label for key plan", () => {
    expect(laneText("plan", [{ name: "plan", label: "準備" }])).toBe("準備");
  });
  it("shows plan when the lane has no label", () => {
    expect(laneText("plan", [{ name: "plan", label: null }])).toBe("plan");
  });
});

describe("a request with every list empty and no current step", () => {
  const empty = {
    request: { id: "req_e", version: 1, title: "t", body: "b", body_missing: false, project: "p", kind: null, tags: [], protocol: null, change_ref: null, updated_ms: 1 },
    lane: "draft",
    steps: [],
    waits: [],
    intakes: [],
    allowed_operations: [],
    history: [],
    missing_sources: [],
    external_notes: [],
  } as unknown as RequestDetail;

  it("gives no current step and no history rows", () => {
    expect(currentStep(empty.steps)).toBeNull();
    expect(newestFirst(visibleHistory(empty.history))).toEqual([]);
    expect(empty.missing_sources.map(describeMissingSource)).toEqual([]);
  });
  it("still reads the managed items, the lane, the editing right and the artifact area", () => {
    expect(managedView(empty)).toBeDefined();
    expect(laneShown(empty)).toBe("draft");
    expect(canEditDraft(empty)).toBe(false);
    expect(artifactArea(empty).kind).toBe("unreadable");
    expect(isDetailBodyUnreadable(empty)).toBe(false);
  });
  it("has the screen say there is no step and no history instead of drawing an empty list", () => {
    const page = readFileSync(new URL("../app/pages/requests/[id].vue", import.meta.url), "utf8");
    expect(page).toContain('data-testid="steps-empty"');
    expect(page).toContain('data-testid="history-empty"');
    expect(page).toMatch(/\?\? \[\]/);
  });
});
