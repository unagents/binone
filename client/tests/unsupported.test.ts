import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { SCREEN_UNSUPPORTED, SERVER_UNSUPPORTED, unsupportedHeadline } from "../app/utils/unsupported";

describe("unsupportedHeadline", () => {
  it("blames the server when nothing else is said", () => {
    expect(unsupportedHeadline("タグと protocol の一覧")).toBe("タグと protocol の一覧: サーバーが未対応です");
    expect(unsupportedHeadline("x", "")).toBe(`x: ${SERVER_UNSUPPORTED}`);
    expect(unsupportedHeadline("x", "  ")).toBe(`x: ${SERVER_UNSUPPORTED}`);
    expect(unsupportedHeadline("x", null)).toBe(`x: ${SERVER_UNSUPPORTED}`);
  });

  it("says what it is given, where the server is not what lacks it", () => {
    const text = unsupportedHeadline("承認・修正の指示・質問への回答", SCREEN_UNSUPPORTED);
    expect(text).toBe("承認・修正の指示・質問への回答: この画面では未対応です");
    expect(text).not.toContain("サーバー");
  });
});

describe("the notice on the settings screen", () => {
  const settings = readFileSync(new URL("../app/pages/settings.vue", import.meta.url), "utf8");
  const notice = settings.match(/<UnsupportedNotice[^>]*>/)?.[0] ?? "";

  it("is about the tags only: the protocol list is read from the server now", () => {
    expect(notice).toContain('what="タグの一覧"');
    expect(notice).toContain("タグを登録・取得するサーバーの操作");
    expect(notice).not.toContain("protocol");
    expect(settings).not.toContain("タグ・protocol");
  });

  it("is read as the headline says it", () => {
    expect(unsupportedHeadline("タグの一覧")).toBe("タグの一覧: サーバーが未対応です");
  });
});
