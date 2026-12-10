import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it } from "vitest";
import { useApi } from "../app/composables/useApi";
import { MUTATIONS, OPERATION_NAMES } from "../app/utils/api/operations";
import { createSampleServer } from "../app/utils/api/sample";
import { setNativeCall } from "../app/utils/api/transport";
import { createProtocolOptions, protocolFromSelect, protocolItems, protocolToSelect, PROTOCOL_UNSET_VALUE, type ProtocolContext, type ProtocolOptionsState } from "../app/utils/protocols";

const call = (server: ReturnType<typeof createSampleServer>, op: string, args?: unknown) => server("api_call", { op, args });
type Schema = { name: string; description: string | null; artifacts: string[]; source: string | null };

describe("protocols: the operation (tasks 5.1)", () => {
  it("is in the operation names and is not a mutation", () => {
    expect(OPERATION_NAMES).toContain("protocols");
    expect(MUTATIONS).not.toContain("protocols");
  });

  it("is answered by the sample server, by project or by request id, in the shape of the contract", async () => {
    const server = createSampleServer();
    for (const args of [{ project: "binone" }, { project: "memory" }, { requestId: "req_1" }]) {
      const rows = (await call(server, "protocols", args)) as Schema[];
      expect(rows.length).toBeGreaterThanOrEqual(2);
      for (const row of rows) {
        expect(typeof row.name).toBe("string");
        expect(row.description === null || typeof row.description === "string").toBe(true);
        expect(Array.isArray(row.artifacts)).toBe(true);
        expect(row.source === null || typeof row.source === "string").toBe(true);
      }
    }
  });

  it("returns different lists for different projects, and the store of the request for a request id", async () => {
    const server = createSampleServer();
    const names = async (args: unknown) => ((await call(server, "protocols", args)) as Schema[]).map((s) => s.name);
    const binone = await names({ project: "binone" });
    const memory = await names({ project: "memory" });
    expect(binone).not.toEqual(memory);
    // req_1 is shown under project binone and kept in the store of binone; req_9 is shown under memory.
    expect(await names({ requestId: "req_1" })).toEqual(binone);
    expect(await names({ requestId: "req_9" })).toEqual(memory);
    // req_10 is shown under project bantou, but it lives in another store: the id decides, not the project.
    const bantou = await names({ project: "bantou" });
    const ten = await names({ requestId: "req_10" });
    expect(ten).not.toEqual(bantou);
    // The request id wins when both are given.
    expect(await names({ project: "memory", requestId: "req_1" })).toEqual(binone);
    // No project: the default store.
    expect(await names({})).toEqual(binone);
  });

  it("fails for a request that does not exist, and fails with the kind asked for", async () => {
    await expect(call(createSampleServer(), "protocols", { requestId: "nope" })).rejects.toMatchObject({ kind: "not_found" });
    await expect(call(createSampleServer({ failWith: "unreachable" }), "protocols", { project: "binone" })).rejects.toMatchObject({ kind: "unreachable" });
  });

  describe("through useApi", () => {
    let restore: () => void = () => {};
    afterEach(() => restore());
    it("is sent to the native side as api_call with the arguments, the missing one as null, and nothing is answered by itself", async () => {
      const sent: { command: string; args?: Record<string, unknown> }[] = [];
      restore = setNativeCall(async (command, args) => {
        sent.push({ command, args });
        return [];
      });
      const api = useApi();
      expect(await api.protocols({ project: "p" })).toEqual([]);
      await api.protocols({ requestId: "r" });
      await api.protocols({});
      expect(sent).toEqual([
        { command: "api_call", args: { op: "protocols", args: { project: "p", requestId: null } } },
        { command: "api_call", args: { op: "protocols", args: { project: null, requestId: "r" } } },
        { command: "api_call", args: { op: "protocols", args: { project: null, requestId: null } } },
      ]);
    });
    it("does not fall back to the sample list when the native side fails", async () => {
      restore = setNativeCall(async () => {
        throw { kind: "unsupported", detail: "x" };
      });
      await expect(useApi().protocols({ project: "binone" })).rejects.toMatchObject({ kind: "unsupported" });
    });
  });
});

const schemas = (...names: string[]): Schema[] => names.map((name) => ({ name, description: `${name} の説明`, artifacts: ["proposal"], source: "package" }));

/** A fetcher whose answers are settled by the test, in the order the test chooses. */
function controlled() {
  const calls: { context: ProtocolContext; resolve: (v: Schema[]) => void; reject: (e: unknown) => void }[] = [];
  const fetcher = (context: ProtocolContext) =>
    new Promise<Schema[]>((resolve, reject) => {
      calls.push({ context, resolve, reject });
    });
  const states: ProtocolOptionsState[] = [];
  const options = createProtocolOptions(fetcher, (s) => states.push({ ...s }));
  return { calls, options, states, last: () => states.at(-1) };
}

describe("createProtocolOptions (tasks 6.1)", () => {
  it("reports loading, then the candidates; an empty list is `empty`, apart from a failure", async () => {
    const t = controlled();
    const done = t.options.load({ project: "p" });
    expect(t.last()).toMatchObject({ status: "loading", candidates: [], error: null });
    t.calls[0]?.resolve(schemas("a", "b"));
    await done;
    expect(t.last()).toMatchObject({ status: "ready", error: null });
    expect(t.last()?.candidates.map((c) => c.name)).toEqual(["a", "b"]);

    const done2 = t.options.load({ project: "q" });
    t.calls[1]?.resolve([]);
    await done2;
    expect(t.last()).toMatchObject({ status: "empty", candidates: [], error: null });

    const done3 = t.options.load({ project: "r" });
    t.calls[2]?.reject({ kind: "unsupported", detail: "x" });
    await done3;
    expect(t.last()).toMatchObject({ status: "failed", candidates: [], error: { kind: "unsupported" } });
  });

  it("turns anything thrown into an ApiError", async () => {
    const t = controlled();
    const done = t.options.load({});
    t.calls[0]?.reject(new Error("boom"));
    await done;
    expect(t.last()).toMatchObject({ status: "failed", error: { kind: "internal" } });
  });

  const outcomes = [
    ["success", "success"],
    ["success", "failure"],
    ["failure", "success"],
    ["failure", "failure"],
  ] as const;
  for (const [older, newer] of outcomes) {
    it(`drops the answer of an older context that arrives after a newer one (older ${older}, newer ${newer})`, async () => {
      const t = controlled();
      const first = t.options.load({ project: "old" });
      const second = t.options.load({ project: "new" });
      const settle = (i: number, kind: "success" | "failure", names: string[]) =>
        kind === "success" ? t.calls[i]?.resolve(schemas(...names)) : t.calls[i]?.reject({ kind: "unreachable", detail: String(i) });
      settle(1, newer, ["fresh"]);
      await second;
      const after = { ...t.last() };
      settle(0, older, ["stale"]);
      await first;
      expect(t.last()).toEqual(after);
      expect(t.last()?.status).toBe(newer === "success" ? "ready" : "failed");
      expect(t.last()?.candidates.map((c) => c.name)).toEqual(newer === "success" ? ["fresh"] : []);
    });
  }

  it("does not let an old answer end the loading of the newer context (the old finally)", async () => {
    const t = controlled();
    const first = t.options.load({ project: "old" });
    const second = t.options.load({ project: "new" });
    t.calls[0]?.resolve(schemas("stale"));
    await first;
    expect(t.last()).toMatchObject({ status: "loading", candidates: [] });
    t.calls[1]?.resolve(schemas("fresh"));
    await second;
    expect(t.last()?.status).toBe("ready");
  });

  it("does not keep the candidates of the earlier context for the new one", async () => {
    const t = controlled();
    const first = t.options.load({ project: "a" });
    t.calls[0]?.resolve(schemas("only-in-a"));
    await first;
    const second = t.options.load({ project: "b" });
    expect(t.last()).toMatchObject({ status: "loading", candidates: [] });
    t.calls[1]?.reject({ kind: "external_unavailable", detail: "x" });
    await second;
    expect(t.last()).toMatchObject({ status: "failed", candidates: [], error: { kind: "external_unavailable" } });
  });

  it("asks again for the current context after a failure, and a success makes it ready", async () => {
    const t = controlled();
    const first = t.options.load({ requestId: "r1" });
    t.calls[0]?.reject({ kind: "unreachable", detail: "x" });
    await first;
    const again = t.options.reload();
    expect(t.calls[1]?.context).toEqual({ requestId: "r1" });
    expect(t.last()).toMatchObject({ status: "loading", error: null });
    t.calls[1]?.resolve(schemas("a"));
    await again;
    expect(t.last()).toMatchObject({ status: "ready", error: null });
  });

  it("asks again for the newest context, not the first one", async () => {
    const t = controlled();
    void t.options.load({ project: "a" });
    void t.options.load({ project: "b" });
    void t.options.reload();
    expect(t.calls[2]?.context).toEqual({ project: "b" });
  });

  it("does nothing on reload before any context was given", async () => {
    const t = controlled();
    await t.options.reload();
    expect(t.calls).toHaveLength(0);
  });

  it("drops what is still on the way once it is disposed", async () => {
    const t = controlled();
    const pending = t.options.load({});
    t.options.dispose();
    t.calls[0]?.resolve(schemas("a"));
    await pending;
    expect(t.states).toHaveLength(1);
  });

  it("never sees the value of the form (the context is the only input)", async () => {
    const t = controlled();
    void t.options.load({ project: "p" });
    expect(t.calls[0]?.context).toEqual({ project: "p" });
    expect(Object.keys(t.options).sort()).toEqual(["dispose", "load", "reload"]);
  });
});

describe("protocolItems (tasks 6.1)", () => {
  const cands = schemas("spec-driven", "minimal");
  const values = (items: { value: string }[]) => items.map((i) => i.value);

  it("always starts with the item that empties the protocol", () => {
    for (const current of ["", "minimal", "gone"]) {
      const items = protocolItems(cands, current);
      expect(items[0]).toMatchObject({ label: "未設定", value: "" });
    }
    expect(protocolItems([], "")[0]).toMatchObject({ label: "未設定", value: "" });
  });

  it("lists the candidates by name after it, with their description", () => {
    const items = protocolItems(cands, "");
    expect(values(items)).toEqual(["", "spec-driven", "minimal"]);
    expect(items[1]).toMatchObject({ label: "spec-driven", description: "spec-driven の説明" });
  });

  it("keeps a current value that is not a candidate at the end, marked, and does not move to the first", () => {
    const items = protocolItems(cands, "gone");
    expect(values(items)).toEqual(["", "spec-driven", "minimal", "gone"]);
    expect(items.at(-1)).toMatchObject({ value: "gone", label: "gone（候補に無い現在の値）", missing: true });
    expect(items.slice(0, -1).every((i) => !i.missing)).toBe(true);
  });

  it("does not mark or repeat a current value that is a candidate", () => {
    const items = protocolItems(cands, "minimal");
    expect(values(items)).toEqual(["", "spec-driven", "minimal"]);
    expect(items.some((i) => i.missing)).toBe(false);
  });

  it("keeps the current value while loading, failed or empty (no candidates)", () => {
    expect(values(protocolItems([], "kept"))).toEqual(["", "kept"]);
  });

  it("adds no item for an empty current value", () => {
    expect(values(protocolItems([], ""))).toEqual([""]);
    expect(protocolItems(cands, "").some((i) => i.missing)).toBe(false);
  });

  it("maps the empty value to one the select accepts and back (a select item cannot be an empty string)", () => {
    expect(PROTOCOL_UNSET_VALUE).not.toBe("");
    expect(protocolToSelect("")).toBe(PROTOCOL_UNSET_VALUE);
    expect(protocolToSelect("a")).toBe("a");
    expect(protocolFromSelect(PROTOCOL_UNSET_VALUE)).toBe("");
    expect(protocolFromSelect("a")).toBe("a");
    expect(protocolFromSelect(undefined)).toBe("");
    expect(protocolFromSelect(null)).toBe("");
  });
});

// No test here mounts a page, so the wiring of the screen is read from its source (as deleteScreens.test.ts does).
const screen = readFileSync(new URL("../app/pages/requests/new.vue", import.meta.url), "utf8");
const fnBody = (name: string) => {
  const start = screen.indexOf(`async function ${name}(`);
  expect(start, name).toBeGreaterThan(-1);
  return screen.slice(start, screen.indexOf("\n}\n", start));
};

describe("the request screen's protocol select (tasks 6.3)", () => {
  const field = screen.slice(screen.indexOf('<UFormField label="protocol"'), screen.indexOf('<UFormField label="タグ"'));

  it("is a select that keeps the testid and writes the chosen name to form.protocol", () => {
    expect(field).toContain("<USelect");
    expect(field).not.toContain("<UInput");
    expect(field).toContain('data-testid="protocol"');
    expect(field).toContain(':items="protocolChoices"');
    expect(screen).toMatch(/protocolChoices = computed\(\(\) => protocolSelectItems\(protocolItems\(protocolState\.value\.candidates, form\.protocol\)\)\)/);
    // A select item cannot have an empty value, so the "未設定" item goes through protocolToSelect / protocolFromSelect.
    expect(field).toMatch(/:model-value="protocolToSelect\(form\.protocol\)"/);
    expect(field).toMatch(/form\.protocol = protocolFromSelect\(/);
    expect(field).toContain('class="w-full"');
    expect(field).toContain("placeholder=");
  });

  it("no longer says that the names are typed in", () => {
    expect(screen).not.toContain("選択肢をサーバーが返さないため、名前を直接入れます");
    expect(screen).not.toContain("例: protocol-a");
  });

  it("shows loading, empty and failed (with the reason and a reload button)", () => {
    for (const id of ["protocol-loading", "protocol-empty", "protocol-error", "protocol-reload"]) expect(field).toContain(`data-testid="${id}"`);
    expect(field).toContain("利用可能な protocol がありません");
    expect(field).toMatch(/<ApiErrorAlert[^>]*protocolState\.error/);
    expect(field).toMatch(/@click="[^"]*protocolOptions\.reload\(\)/);
  });

  it("asks once the request is read, not in loadOptions", () => {
    const all = fnBody("loadAll");
    const after = all.slice(all.indexOf("await Promise.all"));
    expect(after).toContain("loadProtocols()");
    expect(after.indexOf("loadProtocols()")).toBeGreaterThan(after.indexOf("loading.value"));
    expect(all.slice(0, all.indexOf("await Promise.all"))).not.toContain("loadProtocols");
    expect(fnBody("loadOptions")).not.toContain("rotocols");
    expect(fnBody("loadRequest")).not.toContain("rotocols");
  });

  it("asks again for a new project of a new request, and for another request (the id of the url)", () => {
    expect(screen).toMatch(/watch\(\(\) => form\.project, [^]*?\)/);
    const watcher = screen.slice(screen.indexOf("watch(() => form.project"));
    const head = watcher.slice(0, watcher.indexOf("});") + 3);
    expect(head).toContain("loadProtocols()");
    expect(head).toContain("base.value");
    expect(head).toContain("loading.value");
    // `loadedId` changes run loadAll, which asks at its end.
    expect(screen).toMatch(/watch\(loadedId, [^]*?loadAll\(id\)/);
  });

  it("does not ask for the candidates when a request that exists could not be read (tasks 6.3)", () => {
    const all = fnBody("loadAll");
    const after = all.slice(all.indexOf("await Promise.all"));
    // base stays null after a failed read: asking by form.project (empty) could list the default store.
    expect(after).toMatch(/if \([^)]*loadError\.value[^)]*\)[^;\n]*loadProtocols\(\)|loadError\.value[^]*return[^]*loadProtocols\(\)/);
    expect(after).not.toMatch(/^\s*loadProtocols\(\);/m);
  });

  it("asks with the request id and no project for a request that exists, and with the project for a new one", () => {
    const fn = screen.slice(screen.indexOf("function loadProtocols("));
    const body = fn.slice(0, fn.indexOf("\n}\n"));
    expect(body).toMatch(/base\.value[^]*requestId/);
    expect(body).toMatch(/project: form\.project/);
    expect(body).not.toMatch(/requestId:[^}]*project:/);
  });

  it("does not ask again when a saved draft only gets its id in the url", () => {
    const save = fnBody("save");
    expect(save).not.toContain("rotocols");
    // The id in the url is the one base has: loadAll is not run for it.
    expect(screen).toContain("if (id !== (base.value?.id ?? null)) void loadAll(id);");
  });

  it("drops what is on the way when the screen is left", () => {
    expect(screen).toMatch(/onBeforeUnmount\(\(\) => protocolOptions\.dispose\(\)\)|onBeforeUnmount\(protocolOptions\.dispose\)/);
  });

  it("never assigns form.protocol from a fetch (only the select does)", () => {
    const assigns = [...screen.matchAll(/form\.protocol\s*=[^=]/g)];
    expect(assigns).toHaveLength(1);
    expect(screen.slice(assigns[0]?.index ?? 0, (assigns[0]?.index ?? 0) + 50)).toContain("protocolFromSelect");
    expect(screen).not.toMatch(/Object\.assign\(form, \{[^}]*protocol/);
    const util = readFileSync(new URL("../app/utils/protocols.ts", import.meta.url), "utf8");
    expect(util).not.toMatch(/\bform\./);
  });
});

describe("a new client against a server without `protocols` (tasks 7.4)", () => {
  let restore: () => void = () => {};
  afterEach(() => restore());

  it("shows `unsupported` as the failure of the list, keeps the saved protocol, and still saves and submits", async () => {
    const sample = createSampleServer();
    // An older server: only `protocols` is unknown to it (the sample answers the rest).
    restore = setNativeCall(async (command, args) => {
      if (command === "api_call" && (args as { op?: string } | undefined)?.op === "protocols") {
        throw { kind: "unsupported", detail: "Unknown field \"protocols\" on type \"Query\"." };
      }
      return sample(command, args);
    });
    const api = useApi();

    const states: ProtocolOptionsState[] = [];
    const options = createProtocolOptions((c) => api.protocols(c.requestId ? { requestId: c.requestId } : { project: c.project ?? null }), (s) => states.push({ ...s }));
    await options.load({ project: "binone" });
    expect(states.at(-1)).toMatchObject({ status: "failed", candidates: [], error: { kind: "unsupported" } });

    // The saved protocol stays in the items, marked as not among the candidates; nothing is chosen for the user.
    const items = protocolItems(states.at(-1)?.candidates ?? [], "spec-driven");
    expect(items.map((i) => i.value)).toEqual(["", "spec-driven"]);
    expect(items.at(-1)).toMatchObject({ missing: true });

    // Saving and moving to todo work while the list is unavailable.
    const saved = (await api.saveDraft({ title: "t", body: "b", project: "binone", kind: "task", tags: [], protocol: "spec-driven" })) as { id: string; version: number; protocol: string | null };
    expect(saved.protocol).toBe("spec-driven");
    const moved = (await api.submitRequest(saved.id, saved.version)) as { lane: string; protocol: string | null };
    expect(moved.lane).toBe("todo");
    expect(moved.protocol).toBe("spec-driven");
  });
});
