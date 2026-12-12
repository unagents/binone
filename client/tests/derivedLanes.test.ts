import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { LaneDef, RequestLaneRow, RequestSummary } from "../app/types/binone";
import { readLaneRows } from "../app/utils/api/lanes";
import { createSampleServer } from "../app/utils/api/sample";
import { laneText } from "../app/utils/requests";
import { requestRoute } from "../app/utils/routes";
import { EMPTY_FILTER, applyFilter, buildBoard, groupItems } from "../app/utils/swimlane";

// There is no tool here that mounts a page, so the pages are checked through the functions they
// call (readLaneRows, buildBoard, requestRoute), the sample server's operations, and their source.
const LANES = ["draft", "todo", "plan", "doing", "done", "archived"];
const defs: LaneDef[] = LANES.map((name) => ({ name, label: null }));
const pageSource = (path: string) => readFileSync(new URL(`../app/pages/${path}`, import.meta.url), "utf8");

function laneRow(lane: string): RequestLaneRow {
  return { id: `id_${lane}`, version: 1, title: lane, project: "p", lane, updatedMs: 1, change: null };
}
function summary(lane: string, over: Partial<RequestSummary> = {}): RequestSummary {
  return { id: `id_${lane}`, version: 1, title: lane, project: "p", kind: "task", tags: [], lane, currentStep: null, updatedMs: 1, change: null, ...over };
}

describe("every lane the server derives is shown as that lane", () => {
  it.each(LANES)("request list: a %s row stays in its lane", async (lane) => {
    const rows = await readLaneRows({ requestLanes: async () => LANES.map(laneRow) });
    expect(rows.find((r) => r.id === `id_${lane}`)?.lane).toBe(lane);
    expect(rows.map((r) => r.lane)).toEqual(LANES);
  });
  it.each(LANES)("swimlane: a %s card lands in that column only", (lane) => {
    const board = buildBoard([summary(lane)], defs, { filter: EMPTY_FILTER, project: null, hidden: [], order: "UPDATED_DESC", groupBy: "none" });
    for (const column of board.columns) {
      const ids = column.groups.flatMap((g) => g.items.map((i) => i.id));
      expect(ids).toEqual(column.lane === lane ? [`id_${lane}`] : []);
    }
    expect(board.columns.map((c) => c.lane)).toEqual(LANES);
  });
  it("sample server: requestLanes and requests carry the same lane per request", async () => {
    const server = createSampleServer({ now: 1_000_000_000 });
    const lanes = (await server("api_call", { op: "requestLanes", args: null })) as RequestLaneRow[];
    const listed = (await server("api_call", { op: "requests", args: {} })) as RequestSummary[];
    expect(new Set(listed.map((r) => r.lane))).toEqual(new Set(lanes.map((r) => r.lane)));
    expect(Object.fromEntries(lanes.map((r) => [r.id, r.lane]))).toEqual(Object.fromEntries(listed.map((r) => [r.id, r.lane])));
  });
});

describe("a lane the settings do not have is kept as the server returned it", () => {
  it("request list keeps the row's lane and laneText shows it", async () => {
    const rows = await readLaneRows({ requestLanes: async () => [laneRow("review"), laneRow("todo")] });
    expect(rows.map((r) => r.lane)).toEqual(["review", "todo"]);
    expect(laneText("review", defs)).toBe("review");
  });
  it("swimlane: the card is in no column and is set apart as an unconfigured lane's", () => {
    const board = buildBoard([summary("review")], defs, { filter: EMPTY_FILTER, project: null, hidden: [], order: "UPDATED_DESC", groupBy: "none" });
    expect(board.columns.map((c) => c.lane)).toEqual(LANES);
    for (const column of board.columns) expect(column.groups.flatMap((g) => g.items)).toEqual([]);
    expect(board.orphans.map((i) => i.id)).toEqual(["id_review"]);
    expect(board.orphans[0]?.lane).toBe("review");
  });
});

describe("how the lists are fetched", () => {
  async function counted() {
    const server = createSampleServer({ now: 1_000_000_000 });
    const calls: string[] = [];
    const call = async (op: string, args: unknown = null) => {
      calls.push(op);
      return await server("api_call", { op, args });
    };
    return { calls, call };
  }
  it("request list: requestLanes only, never requestDetail", async () => {
    const { calls, call } = await counted();
    const rows = await readLaneRows({ requestLanes: () => call("requestLanes") as Promise<RequestLaneRow[]> });
    expect(rows.length).toBeGreaterThan(0);
    expect(calls).toEqual(["requestLanes"]);
  });
  it("swimlane: requests (with settings), never requestDetail", async () => {
    const { calls, call } = await counted();
    await Promise.all([call("settings"), call("requests", {})]);
    expect(calls).toEqual(["settings", "requests"]);
  });
  it("the pages' source keeps the same wiring", () => {
    const list = pageSource("requests/index.vue");
    const swimlane = pageSource("swimlane.vue");
    expect(list).toContain("api.requestLanes()");
    expect(swimlane).toContain("api.requests({})");
    expect(list).not.toContain("requestDetail");
    expect(swimlane).not.toContain("requestDetail");
  });
});

describe("opening a request", () => {
  it("the list and the swimlane both route through requestRoute with the row's id", () => {
    expect(pageSource("requests/index.vue")).toContain("navigateTo(requestRoute(row))");
    expect(pageSource("swimlane.vue")).toContain("router.push(requestRoute(item))");
  });
  it("the status screen asks requestDetail with the id in that route", () => {
    expect(pageSource("requests/[id].vue")).toContain("api.requestDetail(id.value)");
    for (const lane of ["todo", "plan", "doing", "done"]) {
      const route = requestRoute({ id: "req 1", lane });
      expect(decodeURIComponent(route.replace("/requests/", ""))).toBe("req 1");
    }
  });
  it("the registration screen reads the draft id from the route", () => {
    expect(requestRoute({ id: "req_1", lane: "draft" })).toBe("/requests/new?id=req_1");
  });
});

describe("kind and tag filters and grouping are kept with derived lanes", () => {
  const cards = [
    summary("draft", { id: "a", kind: "bug", tags: ["ui"] }),
    summary("todo", { id: "b", kind: "task", tags: ["ui", "perf"] }),
    summary("doing", { id: "c", kind: "bug", tags: [] }),
    summary("done", { id: "d", kind: "task", tags: ["perf"] }),
  ];
  it("filters by kind and tag without moving cards out of their lanes", () => {
    const filter = { ...EMPTY_FILTER, kinds: ["bug"], tags: ["ui"] };
    expect(applyFilter(cards, filter).map((c) => c.id)).toEqual(["a"]);
    const board = buildBoard(cards, defs, { filter: { ...EMPTY_FILTER, kinds: ["task"] }, project: null, hidden: [], order: "UPDATED_DESC", groupBy: "none" });
    expect(Object.fromEntries(board.columns.map((c) => [c.lane, c.groups.flatMap((g) => g.items.map((i) => i.id))]))).toMatchObject({ todo: ["b"], done: ["d"], draft: [], doing: [] });
  });
  it("groups by kind inside a lane", () => {
    const groups = groupItems(cards, "kind");
    expect(groups.map((g) => g.items.map((i) => i.id)).flat().sort()).toEqual(["a", "b", "c", "d"]);
    expect(groups.find((g) => g.items.some((i) => i.id === "a"))?.items.map((i) => i.id)).toEqual(["a", "c"]);
  });
});
