import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { bandText, newNotifications, withoutBand } from "../app/utils/notifications";
import type { Notification } from "../app/types/binone";

function n(id: number, at_ms: number, summary = "s", source_session: string | null = null): Notification {
  return { id, source_session, summary, request_id: null, question_id: null, at_ms };
}

describe("newNotifications", () => {
  it("finds nothing new on the first load", () => {
    expect(newNotifications(null, [n(1, 10), n(2, 20)])).toEqual([]);
  });
  it("returns only the ids not seen before, newest first", () => {
    const previous = [n(1, 10)];
    const next = [n(1, 10), n(2, 20), n(3, 30)];
    expect(newNotifications(previous, next).map((x) => x.id)).toEqual([3, 2]);
  });
  it("finds nothing when the list is the same or shorter", () => {
    expect(newNotifications([n(1, 10), n(2, 20)], [n(2, 20)])).toEqual([]);
    expect(newNotifications([], [])).toEqual([]);
  });
  it("treats a first list that was empty as known", () => {
    expect(newNotifications([], [n(1, 10)]).map((x) => x.id)).toEqual([1]);
  });
  it("breaks ties on the time by id", () => {
    expect(newNotifications([], [n(1, 10), n(2, 10)]).map((x) => x.id)).toEqual([2, 1]);
  });
});

describe("bandText", () => {
  it("names the session and keeps a short summary", () => {
    expect(bandText(n(1, 1, "どの案で進めますか", "worker-1"))).toEqual({ source: "worker-1", summary: "どの案で進めますか" });
  });
  it("cuts a long summary and falls back to a name without a session", () => {
    const text = bandText(n(1, 1, "あ".repeat(100)), 10);
    expect(text.summary).toBe(`${"あ".repeat(10)}…`);
    expect(text.source).toBe("binone");
  });
});

describe("withoutBand", () => {
  it("drops only the dismissed one", () => {
    expect(withoutBand([n(1, 1), n(2, 2)], 1).map((x) => x.id)).toEqual([2]);
  });
});

describe("an empty notification list", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.resetModules();
  });

  it("finds nothing new and leaves nothing on the band", () => {
    expect(newNotifications(null, [])).toEqual([]);
    expect(newNotifications([n(1, 10)], [])).toEqual([]);
    expect(withoutBand([], 1)).toEqual([]);
  });

  it("is shown as empty, not as a failure, and raises no band", async () => {
    const store = new Map<string, { value: unknown }>();
    vi.stubGlobal("useState", (key: string, init: () => unknown) => {
      if (!store.has(key)) store.set(key, { value: init() });
      return store.get(key);
    });
    vi.stubGlobal("useApi", () => ({ notifications: async () => [] }));
    vi.resetModules();
    const { useNotificationFeed } = await import("../app/composables/useNotificationFeed");
    const feed = useNotificationFeed();
    await feed.refresh();
    await feed.refresh();
    expect(feed.list.value).toEqual([]);
    expect(feed.bands.value).toEqual([]);
    expect(feed.error.value).toBeNull();
  });

  it("makes the screen say there is none, and the band draws one strip per notification only", () => {
    const page = readFileSync(new URL("../app/pages/notifications.vue", import.meta.url), "utf8");
    expect(page).toMatch(/v-else-if="list && !error"[^>]*data-testid="notifications-empty"[^>]*>通知はまだありません。/);
    const band = readFileSync(new URL("../app/components/NotificationBand.vue", import.meta.url), "utf8");
    expect(band).toMatch(/v-for="n in bands"/);
  });
});
