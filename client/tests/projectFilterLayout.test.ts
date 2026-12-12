import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createSampleServer } from "../app/utils/api/sample";
import { effectiveProject, projectSelect, projectToSelect, readProjects } from "../app/utils/projectFilter";

// No tool here mounts a page, so the wiring is read from the source (as in deleteScreens.test.ts);
// the read of the projects is a plain function, played by the sample server.
const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");
const layout = read("../app/layouts/default.vue");
const composable = read("../app/composables/useProjectFilter.ts");

const fromServer = (server: ReturnType<typeof createSampleServer>) => async () => (await server("api_call", { op: "projects", args: null })) as string[];

describe("reading the projects for the select", () => {
  it("gives the server's list", async () => {
    expect(await readProjects(fromServer(createSampleServer()))).toEqual({ projects: expect.arrayContaining(["binone", "bantou", "memory"]), error: null });
  });
  it("gives no project and the error when the server fails, so the select has 全対象 only", async () => {
    const state = await readProjects(fromServer(createSampleServer({ failWith: "unreachable" })));
    expect(state.projects).toEqual([]);
    expect(state.error?.kind).toBe("unreachable");
  });
});

// `load` writes what readProjects gives into `projects`; the select and the screens read the choice
// through effectiveProject, and `project` itself is never written by it.
describe("a failed read after a choice was made", () => {
  const chosen = "binone";
  const view = (projects: string[]) => {
    const effective = effectiveProject(chosen, projects);
    return { effective, shown: projectToSelect(effective, projectSelect(projects).all), all: projectSelect(projects).all };
  };
  it("shows 全対象 and filters nothing, keeps the choice, and returns to it when a read succeeds", async () => {
    const ok = await readProjects(fromServer(createSampleServer()));
    expect(view(ok.projects).effective).toBe(chosen);
    const failed = await readProjects(fromServer(createSampleServer({ failWith: "unreachable" })));
    const down = view(failed.projects);
    expect(failed.error).not.toBeNull();
    expect(down.effective).toBeNull();
    expect(down.shown).toBe(down.all);
    const again = await readProjects(fromServer(createSampleServer()));
    expect(view(again.projects).effective).toBe(chosen);
  });
  it("is wired so: load only writes projects and error, and select and screens use the effective choice", () => {
    const load = composable.slice(composable.indexOf("async function load"));
    expect(load).not.toContain("project.value =");
    expect(composable).toContain("effectiveProject(project.value, projects.value)");
    expect(composable).toContain("projectToSelect(effective.value,");
    expect(read("../app/pages/requests/index.vue")).toContain("effective: project");
    expect(read("../app/pages/swimlane.vue")).toContain("effective: project");
  });
});

describe("the composable", () => {
  it("keeps the choice in one useState, not in storage or the URL", () => {
    expect(composable).toContain('"binone-project-filter"');
    expect(composable).toContain("useState");
    expect(composable).not.toMatch(/localStorage|sessionStorage|useRoute|router/);
    expect(composable).toContain("api.projects()");
  });
});

describe("the layout", () => {
  it("puts the select above the nav, shown when connected, and shows a failed read with ApiErrorAlert", () => {
    expect(layout).toContain('data-testid="project-filter"');
    expect(layout).toContain("useProjectFilter");
    expect(layout).toContain("ApiErrorAlert");
    expect(layout.indexOf('data-testid="project-filter"')).toBeLessThan(layout.indexOf('data-testid="app-nav"'));
    for (const id of ["app-header", "app-nav", "connection-link"]) expect(layout).toContain(`data-testid="${id}"`);
    const select = layout.slice(layout.lastIndexOf("<", layout.indexOf('data-testid="project-filter"')));
    expect(select).toContain("USelect");
    // the same condition as the nav
    const row = layout.slice(layout.lastIndexOf("<", layout.indexOf('data-testid="project-filter-row"')), layout.indexOf(">", layout.indexOf('data-testid="project-filter-row"')));
    expect(row).toContain('v-if="connected"');
  });
});

describe("a project registered just now reaches the select", () => {
  it("is reloaded after createProject on both screens, which use only load", () => {
    for (const path of ["../app/pages/projects.vue", "../app/pages/requests/new.vue"]) {
      const source = read(path);
      expect(source).toContain("const { load: loadProjectChoices } = useProjectFilter();");
      expect(source.indexOf("loadProjectChoices()")).toBeGreaterThan(source.indexOf("api.createProject("));
    }
  });
});
