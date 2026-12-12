import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createSampleServer } from "../app/utils/api/sample";
import { emptyForm } from "../app/utils/requests";

// No tool here mounts a page, so what each screen does with the project filter is read from its
// source (as in deleteScreens.test.ts).
const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const list = read("../app/pages/requests/index.vue");
const swimlane = read("../app/pages/swimlane.vue");
const call = (server: ReturnType<typeof createSampleServer>, op: string, args?: unknown) => server("api_call", { op, args: args ?? null });

describe("the request list", () => {
  it("filters its rows by the choice, and does not read again when the choice changes", () => {
    expect(list).toContain("filterByProject(data.value?.rows ?? [], project.value)");
    expect(list).toContain("const { effective: project } = useProjectFilter();");
    expect(list).toContain("useProjectFilter");
    // the read (requestLanes) is the same as before: it does not mention the choice and is not watched
    const fetcher = list.slice(list.indexOf("useScreenData("), list.indexOf("const shownRows"));
    expect(fetcher).toContain("api.requestLanes()");
    expect(fetcher).not.toMatch(/project/);
    expect(list).not.toMatch(/watch\(/);
    expect(list.match(/api\.requestLanes\(/g)).toHaveLength(1);
  });
});

describe("the swimlane", () => {
  it("has no project select of its own, and builds the board from the shared choice", () => {
    expect(swimlane).not.toContain("filter-project");
    expect(swimlane).not.toContain("projectChoices");
    expect(swimlane).not.toContain("~/utils/projectFilter");
    expect(swimlane).toContain("useProjectFilter");
    expect(swimlane).toMatch(/buildBoard\([^)]*project/);
    expect(swimlane).not.toMatch(/filter\.project/);
  });
  it("clears only the kinds and tags with 絞り込みを解除", () => {
    const clear = swimlane.slice(swimlane.indexOf("function clearFilter"), swimlane.indexOf("function formatTime"));
    expect(clear).toContain("filter.kinds = []");
    expect(clear).toContain("filter.tags = []");
    expect(clear).not.toMatch(/project/i);
  });
  it("keeps the grouping and ordering by project", () => {
    expect(swimlane).toContain("プロジェクト別");
    expect(swimlane).toContain("PROJECT_ASC");
  });
});

describe("the screens the filter does not touch", () => {
  const untouched = [
    "../app/pages/notifications.vue",
    "../app/composables/useNotificationFeed.ts",
    "../app/components/NotificationBand.vue",
    "../app/pages/settings.vue",
    "../app/pages/requests/[id].vue",
  ];
  for (const path of untouched) {
    it(`${path} does not read the choice`, () => {
      expect(read(path)).not.toMatch(/useProjectFilter|binone-project-filter/);
    });
  }
  it("projects.vue and new.vue only reload the choices, without reading the choice", () => {
    for (const path of ["../app/pages/projects.vue", "../app/pages/requests/new.vue"]) {
      const source = read(path);
      expect(source.match(/useProjectFilter/g)).toHaveLength(1);
      expect(source).toContain("const { load: loadProjectChoices } = useProjectFilter();");
    }
  });
  it("starts the project of a new request empty", () => {
    expect(emptyForm().project).toBe("");
    expect(read("../app/pages/requests/new.vue")).toContain("emptyForm()");
  });
});

describe("the sample server", () => {
  it("has requests in several projects and a project with none", async () => {
    const server = createSampleServer();
    const projects = (await call(server, "projects")) as string[];
    const requests = (await call(server, "requests", {})) as { project: string }[];
    const used = new Set(requests.map((r) => r.project));
    expect(projects.filter((p) => used.has(p)).length).toBeGreaterThanOrEqual(2);
    expect(projects.filter((p) => !used.has(p))).toHaveLength(1);
  });
});
