import { afterEach, describe, expect, it } from "vitest";
import { useApi } from "../app/composables/useApi";
import { MUTATIONS, OPERATION_NAMES } from "../app/utils/api/operations";
import { createSampleServer } from "../app/utils/api/sample";
import { setNativeCall } from "../app/utils/api/transport";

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
