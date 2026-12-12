import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { API_ERROR_KINDS, describeApiError, isApiError, pointsToConnection, toApiError } from "../app/utils/api/errors";
import { createLoader, type LoaderState } from "../app/utils/api/loader";
import { MUTATIONS, OPERATION_NAMES } from "../app/utils/api/operations";
import { readLaneRows } from "../app/utils/api/lanes";
import { createSampleServer } from "../app/utils/api/sample";

const ops = readFileSync(new URL("../src-tauri/src/api/ops.rs", import.meta.url), "utf8");
const errorRs = readFileSync(new URL("../src-tauri/src/api/error.rs", import.meta.url), "utf8");

describe("the operation names", () => {
  it("are the ones the native allowlist has", () => {
    const body = ops.slice(ops.indexOf("pub fn name(self)"), ops.indexOf("pub fn parse"));
    const native = [...body.matchAll(/=> "([A-Za-z]+)"/g)].map((m) => m[1]);
    expect([...OPERATION_NAMES].sort()).toEqual([...native].sort());
  });
  it("mark the same mutations as the native side", () => {
    const body = ops.slice(ops.indexOf("pub fn is_mutation"), ops.indexOf("pub fn shape"));
    const native = [...body.matchAll(/Operation::([A-Za-z]+)/g)].map((m) => (m[1] ?? "").replace(/^./, (c) => c.toLowerCase()));
    expect([...MUTATIONS].sort()).toEqual([...native].sort());
  });
});

describe("the error kinds", () => {
  it("are the ones the native side has", () => {
    const body = errorRs.slice(errorRs.indexOf("pub enum ApiErrorKind"), errorRs.indexOf("pub struct ApiError"));
    const native = [...body.matchAll(/^\s{4}([A-Z][A-Za-z]+),/gm)].map((m) => (m[1] ?? "").replace(/(?<!^)([A-Z])/g, "_$1").toLowerCase());
    expect([...API_ERROR_KINDS].sort()).toEqual([...native].sort());
  });
  it("each has a text for the screen", () => {
    for (const kind of API_ERROR_KINDS) {
      const text = describeApiError(kind, "192.168.0.10:47610");
      expect(text.title.length).toBeGreaterThan(0);
      expect(text.description.length).toBeGreaterThan(0);
    }
  });
  it("tell a possibly-accepted change apart from a refused one", () => {
    expect(describeApiError("outcome_unknown").description).toContain("重ねて送らず");
    expect(describeApiError("external_unavailable").description).toContain("受け付けられていません");
  });
  it("send the user to the connection screen only when the connection is the thing to check", () => {
    expect(pointsToConnection("unauthorized")).toBe(true);
    expect(pointsToConnection("conflict")).toBe(false);
  });
  it("turn anything thrown into an error of ours", () => {
    expect(isApiError({ kind: "conflict", detail: "x" })).toBe(true);
    expect(isApiError({ kind: "nope", detail: "x" })).toBe(false);
    expect(toApiError(new Error("boom"))).toEqual({ kind: "internal", detail: "Error: boom" });
  });
});

describe("createLoader", () => {
  function recorder() {
    const states: LoaderState<number>[] = [];
    return { states, onState: (s: LoaderState<number>) => states.push({ ...s }) };
  }
  it("reports loading, then the data", async () => {
    const r = recorder();
    await createLoader(async () => 1, r.onState).load();
    expect(r.states.map((s) => [s.loading, s.data])).toEqual([[true, null], [false, 1]]);
  });
  it("reports a failure as an ApiError and keeps the data read before", async () => {
    const r = recorder();
    let n = 0;
    const loader = createLoader(async () => {
      if (++n === 2) throw { kind: "unreachable", detail: "no" };
      return n;
    }, r.onState);
    await loader.load();
    await loader.load();
    expect(r.states.at(-1)).toEqual({ data: 1, error: { kind: "unreachable", detail: "no" }, loading: false });
  });
  it("drops the answer of an older load", async () => {
    const r = recorder();
    const resolvers: Array<(v: number) => void> = [];
    const loader = createLoader(() => new Promise<number>((res) => resolvers.push(res)), r.onState);
    const first = loader.load();
    const second = loader.load();
    resolvers[1]?.(2);
    await second;
    resolvers[0]?.(1);
    await first;
    expect(r.states.at(-1)?.data).toBe(2);
  });
  it("drops answers after the screen was left", async () => {
    const r = recorder();
    let resolve: (v: number) => void = () => {};
    const loader = createLoader(() => new Promise<number>((res) => (resolve = res)), r.onState);
    const pending = loader.load();
    loader.dispose();
    resolve(5);
    await pending;
    expect(r.states).toHaveLength(1);
  });
});

describe("the sample server", () => {
  const call = (server: ReturnType<typeof createSampleServer>, op: string, args?: unknown) => server("api_call", { op, args });
  type Detail = { artifacts: unknown[]; missing_sources: unknown[] };
  it("returns a present proposal without approval for req_6, and an approved one with its day for req_7", async () => {
    const server = createSampleServer();
    const six = (await call(server, "requestDetail", { id: "req_6" })) as Detail;
    expect(six.artifacts).toEqual([{ name: "proposal", status: "done", present: true, approval: { state: "none" } }]);
    const seven = (await call(server, "requestDetail", { id: "req_7" })) as Detail;
    expect(seven.artifacts).toEqual([{ name: "proposal", status: "done", present: true, approval: { state: "approved", approved_at: "2026-12-01" } }]);
  });
  it("returns the content of those two, without frontmatter", async () => {
    const server = createSampleServer();
    for (const requestId of ["req_6", "req_7"]) {
      const got = (await call(server, "artifact", { requestId, artifactRef: "proposal" })) as { content: string };
      expect(got.content.length).toBeGreaterThan(0);
      expect(got.content.split("\n")[0]).not.toBe("---");
    }
  });
  it("returns a proposal not there yet for the ready request", async () => {
    const got = (await call(createSampleServer(), "requestDetail", { id: "req_8" })) as Detail;
    expect(got.artifacts).toEqual([{ name: "proposal", status: "ready", present: false, approval: { state: "none" } }]);
  });
  it("returns empty artifacts and the proposal's row for the unreadable request", async () => {
    const got = (await call(createSampleServer(), "requestDetail", { id: "req_9" })) as Detail;
    expect(got.artifacts).toEqual([]);
    expect(got.missing_sources).toEqual([expect.objectContaining({ item: "artifact", artifact: "proposal", reason: "unavailable" })]);
  });
  it("fails the content of the request whose document cannot be read", async () => {
    const server = createSampleServer();
    const got = (await call(server, "requestDetail", { id: "req_10" })) as Detail;
    expect(got.artifacts).toEqual([{ name: "proposal", status: "done", present: true, approval: { state: "none" } }]);
    await expect(call(server, "artifact", { requestId: "req_10", artifactRef: "proposal" })).rejects.toMatchObject({ kind: "external_unavailable" });
  });
  it("keeps the existing requests' artifacts empty", async () => {
    const server = createSampleServer();
    for (const id of ["req_1", "req_2", "req_3", "req_4", "req_5"]) {
      expect(((await call(server, "requestDetail", { id })) as Detail).artifacts).toEqual([]);
    }
  });
  type Entry = { name: string; capability?: string; status: string; present: boolean; approval: { state: string; approved_at?: string } };
  type DetailOf = { artifacts: Entry[]; missing_sources: Array<Record<string, unknown>> };
  const detailOf = async (server: ReturnType<typeof createSampleServer>, id: string) => (await call(server, "requestDetail", { id })) as DetailOf;
  const keyOf = (e: Entry) => `${e.name}|${e.capability ?? ""}`;
  it("returns four done artifacts with two capabilities and mixed approval for req_12", async () => {
    const got = await detailOf(createSampleServer(), "req_12");
    expect(got.artifacts.map((e) => e.name)).toEqual(expect.arrayContaining(["proposal", "design", "tasks", "specs"]));
    expect(got.artifacts.every((e) => e.status === "done" && e.present)).toBe(true);
    const documents = got.artifacts.filter((e) => e.name === "specs");
    expect(documents).toHaveLength(2);
    expect(documents.every((e) => typeof e.capability === "string" && e.capability.length > 0)).toBe(true);
    expect(new Set(documents.map((e) => e.capability)).size).toBe(2);
    expect(got.artifacts.some((e) => e.approval.state === "approved" && /^\d{4}-\d{2}-\d{2}$/.test(e.approval.approved_at ?? ""))).toBe(true);
    expect(got.artifacts.some((e) => e.approval.state === "none")).toBe(true);
    expect(got.missing_sources).toEqual([]);
  });
  it("returns the step-by-step case for req_13: proposal done, design ready, tasks and specs blocked", async () => {
    const got = await detailOf(createSampleServer(), "req_13");
    expect(got.artifacts.map((e) => [e.name, e.status, e.present])).toEqual([
      ["proposal", "done", true],
      ["design", "ready", false],
      ["tasks", "blocked", false],
      ["specs", "blocked", false],
    ]);
  });
  it("returns an unknown word and an unknown name for req_14", async () => {
    const got = await detailOf(createSampleServer(), "req_14");
    expect(got.artifacts.some((e) => !["done", "ready", "blocked"].includes(e.status))).toBe(true);
    expect(got.artifacts.some((e) => !["proposal", "design", "tasks", "specs"].includes(e.name))).toBe(true);
  });
  it("returns a row without a name for req_15 (status could not be read)", async () => {
    const got = await detailOf(createSampleServer(), "req_15");
    expect(got.missing_sources).toHaveLength(1);
    expect(got.missing_sources[0]).toMatchObject({ item: "artifact", reason: "unreadable" });
    expect(got.missing_sources[0]!.artifact ?? null).toBeNull();
  });
  it("returns a specs row whose capability cannot be taken out, next to another artifact's entry, for req_16", async () => {
    const got = await detailOf(createSampleServer(), "req_16");
    expect(got.missing_sources).toHaveLength(1);
    expect(got.missing_sources[0]).toMatchObject({ item: "artifact", artifact: "specs", reason: "unreadable" });
    expect(got.artifacts.length).toBeGreaterThan(0);
    expect(got.artifacts.some((e) => e.name !== "specs")).toBe(true);
  });
  it("returns a document whose content cannot be read for req_17", async () => {
    const server = createSampleServer();
    const got = await detailOf(server, "req_17");
    const failing = got.artifacts.filter((e) => e.present);
    expect(failing.length).toBeGreaterThan(1);
    let failed = 0;
    for (const e of failing) {
      try {
        await call(server, "artifact", { requestId: "req_17", artifactRef: e.name, capability: e.capability ?? null });
      } catch (error) {
        expect(error).toMatchObject({ kind: "external_unavailable" });
        failed += 1;
      }
    }
    expect(failed).toBeGreaterThan(0);
    expect(failed).toBeLessThan(failing.length);
  });
  it("picks a document by name and capability, without frontmatter, and fails for a missing one", async () => {
    const server = createSampleServer();
    const got = await detailOf(server, "req_12");
    const bodies = new Set<string>();
    for (const e of got.artifacts) {
      const doc = (await call(server, "artifact", { requestId: "req_12", artifactRef: e.name, capability: e.capability })) as { artifact_ref: string; content: string };
      expect(doc.artifact_ref).toBe(e.name);
      expect(doc.content.length).toBeGreaterThan(0);
      expect(doc.content.split("\n")[0]).not.toBe("---");
      bodies.add(`${keyOf(e)}\n${doc.content}`);
    }
    expect(bodies.size).toBe(got.artifacts.length);
    const contents = new Set([...bodies].map((b) => b.split("\n").slice(1).join("\n")));
    expect(contents.size).toBe(got.artifacts.length);
    await expect(call(server, "artifact", { requestId: "req_12", artifactRef: "specs", capability: "no/such" })).rejects.toBeDefined();
    await expect(call(server, "artifact", { requestId: "req_12", artifactRef: "nothing" })).rejects.toBeDefined();
    await expect(call(server, "artifact", { requestId: "req_13", artifactRef: "design" })).rejects.toBeDefined();
  });
  it("keeps the requests before the change with the same entries (a proposal only, no capability)", async () => {
    const server = createSampleServer();
    for (const id of ["req_6", "req_7", "req_8", "req_10"]) {
      const got = await detailOf(server, id);
      expect(got.artifacts).toHaveLength(1);
      expect(got.artifacts[0]).not.toHaveProperty("capability");
    }
  });
  it("answers the connection commands", async () => {
    const server = createSampleServer();
    expect(await server("restore")).toMatchObject({ state: "connected" });
    expect(await server("default_port")).toBe(47610);
  });
  it("refuses a name that is not in the allowlist", async () => {
    await expect(call(createSampleServer(), "dropEverything", {})).rejects.toMatchObject({ kind: "invalid_input" });
  });
  it("fails like the native side when asked to", async () => {
    await expect(call(createSampleServer({ failWith: "unauthorized" }), "projects")).rejects.toMatchObject({ kind: "unauthorized" });
  });
  it("saves a draft, conflicts on an old version, and submits", async () => {
    const server = createSampleServer();
    const draft = (await call(server, "saveDraft", { title: "a", project: "binone", kind: "task" })) as { id: string; version: number; lane: string };
    expect(draft.lane).toBe("draft");
    const updated = (await call(server, "saveDraft", { id: draft.id, version: draft.version, title: "b" })) as { version: number };
    await expect(call(server, "saveDraft", { id: draft.id, version: draft.version, title: "c" })).rejects.toMatchObject({ kind: "conflict" });
    const submitted = (await call(server, "submitRequest", { id: draft.id, version: updated.version })) as { lane: string };
    expect(submitted.lane).toBe("todo");
  });
  it("checks a draft without changing it, and submits a batch all or nothing", async () => {
    const server = createSampleServer();
    const save = async (title: string, protocol: string) =>
      (await call(server, "saveDraft", { title, project: "binone", kind: "task", protocol })) as { id: string; version: number };
    const good = await save("a", "p");
    const bad = await save("b", "");
    const listed = (await call(server, "requests", {})) as { id: string; version: number }[];
    expect(listed.find((r) => r.id === good.id)?.version).toBe(good.version);

    expect(await call(server, "checkSubmitRequest", { id: good.id, version: good.version })).toMatchObject({ ok: true, code: null });
    expect(await call(server, "checkSubmitRequest", { id: bad.id, version: bad.version })).toMatchObject({ ok: false, code: "incomplete", missing: ["protocol"] });
    expect(await call(server, "checkSubmitRequest", { id: good.id, version: good.version + 9 })).toMatchObject({ code: "version_conflict" });
    expect(await call(server, "checkSubmitRequest", { id: "nope", version: 1 })).toMatchObject({ code: "not_found" });

    const refused = (await call(server, "submitRequests", { items: [good, bad].map(({ id, version }) => ({ id, version })) })) as { ok: boolean; requests: unknown[] };
    expect(refused.ok).toBe(false);
    expect(await call(server, "checkSubmitRequest", { id: good.id, version: good.version })).toMatchObject({ ok: true });
    const done = (await call(server, "submitRequests", { items: [{ id: good.id, version: good.version }] })) as { ok: boolean; requests: { lane: string }[] };
    expect(done.ok).toBe(true);
    expect(done.requests.map((r) => r.lane)).toEqual(["todo"]);
    expect(await call(server, "checkSubmitRequest", { id: good.id, version: good.version + 1 })).toMatchObject({ code: "not_draft" });
    await expect(call(server, "submitRequests", { items: [] })).rejects.toMatchObject({ kind: "invalid_input" });
  });
  it("keeps draft first in the settings", async () => {
    const server = createSampleServer();
    const view = (await call(server, "settings")) as { settings: { lanes: { name: string }[] } };
    const lanes = [...view.settings.lanes].reverse();
    await expect(call(server, "updateSettings", { settings: { ...view.settings, lanes } })).rejects.toMatchObject({ kind: "invalid_input" });
  });
});

describe("the rows of the request list", () => {
  const row = { id: "a", version: 1, title: "t", project: "p", lane: "todo", updatedMs: 5, change: "c" };
  const summary = { id: "b", version: 2, title: "u", project: "p", kind: "k", tags: ["x"], lane: "draft", currentStep: null, updatedMs: 6, change: null };
  it("come from requestLanes when the server knows it", async () => {
    let asked = 0;
    const api = { requestLanes: async () => [row], requests: async () => { asked++; return []; } };
    const rows = await readLaneRows(api);
    expect(rows).toEqual([row]);
    expect(asked).toBe(0);
  });
  it("surface unsupported without falling back to body-fetching requests", async () => {
    let asked = 0;
    const failure = { kind: "unsupported", detail: 'Unknown field "requestLanes"' };
    const api = {
      requestLanes: async () => { throw failure; },
      requests: async () => { asked++; return [summary]; },
    };
    await expect(readLaneRows(api)).rejects.toBe(failure);
    expect(asked).toBe(0);
  });
  it("fail as they are for any other failure, without asking requests", async () => {
    let asked = 0;
    const failure = { kind: "external_unavailable", detail: "store a" };
    const api = { requestLanes: async () => { throw failure; }, requests: async () => { asked++; return []; } };
    await expect(readLaneRows(api)).rejects.toBe(failure);
    expect(asked).toBe(0);
  });
  it("has the sample server's lane list hold archived and not the old archive name", async () => {
    const server = createSampleServer({ now: 1_000_000_000 });
    const view = (await server("api_call", { op: "settings", args: null })) as { settings: { lanes: { name: string }[] } };
    const names = view.settings.lanes.map((l) => l.name);
    expect(names).toContain("archived");
    expect(names).not.toContain("archive");
  });
  it("are answered by the sample server without a managed item, and are the lanes of requests", async () => {
    const server = createSampleServer({ now: 1_000_000_000 });
    const lanes = (await server("api_call", { op: "requestLanes", args: null })) as Record<string, unknown>[];
    const listed = (await server("api_call", { op: "requests", args: {} })) as { id: string; lane: string }[];
    expect(lanes.length).toBe(listed.length);
    for (const r of lanes) expect(Object.keys(r).sort()).toEqual(["change", "id", "lane", "project", "title", "updatedMs", "version"]);
    expect(Object.fromEntries(lanes.map((r) => [r.id, r.lane]))).toEqual(Object.fromEntries(listed.map((r) => [r.id, r.lane])));
  });
});
