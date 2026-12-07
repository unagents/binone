import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";

// There is no tool here that mounts a page, so the settings screen is checked through its source
// (that the buttons are wired to the functions that decide whether they can be pressed), and
// `useUpdate` is run with Nuxt's `useState` stood in for and the native side replaced.
const settings = readFileSync(new URL("../app/pages/settings.vue", import.meta.url), "utf8");

/** The `<UButton ...>` tag that carries `data-testid="<id>"`. */
function buttonTag(id: string): string {
  const tag = [...settings.matchAll(/<UButton\b[^>]*>/g)].map((m) => m[0]).find((t) => t.includes(`data-testid="${id}"`));
  if (!tag) throw new Error(`no button with data-testid="${id}"`);
  return tag;
}

describe("the settings screen's update buttons", () => {
  it("gets what it needs from useUpdate and utils/update", () => {
    expect(settings).toMatch(/canPressCheck, canPressUpdate/);
    expect(settings).toMatch(/const \{[^}]*\bchecking\b[^}]*\bupdating\b[^}]*\} = useUpdate\(\)/);
  });
  it("disables 更新を確認 while a check or an update runs, by canPressCheck", () => {
    const tag = buttonTag("check-update");
    expect(tag).toContain(':disabled="!canPressCheck(checking, updating)"');
    expect(tag).toContain('@click="runCheck"');
    expect(tag).toContain(':loading="checking"');
  });
  it("disables 更新 while a check or an update runs, by canPressUpdate", () => {
    const tag = buttonTag("run-update");
    expect(tag).toContain(':disabled="!canPressUpdate(checking, updating)"');
    expect(tag).toContain('@click="update"');
    expect(tag).toContain(':loading="updating"');
  });
  it("labels the check button 更新を確認 and the update button 更新", () => {
    expect(settings).toMatch(/data-testid="check-update"[^>]*>更新を確認<\/UButton>/);
    expect(settings).toMatch(/data-testid="run-update"[^>]*>更新<\/UButton>/);
  });
});

describe("the check after startup", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it("is made once however many times it is asked for", async () => {
    const store = new Map<string, { value: unknown }>();
    vi.stubGlobal("useState", (key: string, init: () => unknown) => {
      if (!store.has(key)) store.set(key, { value: init() });
      return store.get(key);
    });
    vi.resetModules();
    const { setNativeCall } = await import("../app/utils/api/transport");
    const calls: string[] = [];
    const restore = setNativeCall(async (command) => {
      calls.push(command);
      return { state: "up_to_date", current: "1.0.0", latest: "1.0.0" };
    });
    try {
      const { useUpdate } = await import("../app/composables/useUpdate");
      const first = useUpdate();
      first.checkAtStartup();
      useUpdate().checkAtStartup();
      first.checkAtStartup();
      await vi.waitFor(() => expect(first.checking.value).toBe(false));
      expect(calls).toEqual(["check_update"]);
      // Asked again after the first has ended (a screen that mounts later): not made again.
      useUpdate().checkAtStartup();
      await Promise.resolve();
      expect(first.checking.value).toBe(false);
      expect(calls).toEqual(["check_update"]);
      expect(first.check.value).toEqual({ state: "up_to_date", current: "1.0.0", latest: "1.0.0" });
      // Only the button asks after that.
      await first.runCheck();
      expect(calls).toEqual(["check_update", "check_update"]);
    } finally {
      restore();
    }
  });
});
