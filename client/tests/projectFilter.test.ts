import { describe, expect, it } from "vitest";
import { ALL_PROJECTS_LABEL, allProjectsValue, effectiveProject, projectFromSelect, projectSelect, projectToSelect } from "../app/utils/projectFilter";
import { filterByProject } from "../app/utils/swimlane";

describe("the project select", () => {
  it("offers 全対象 first, then the projects in the given order", () => {
    const select = projectSelect(["memory", "binone", "bantou"]);
    expect(ALL_PROJECTS_LABEL).toBe("全対象");
    expect(select.items.map((item) => item.label)).toEqual(["全対象", "memory", "binone", "bantou"]);
    expect(select.items[0]?.value).toBe(select.all);
  });

  it("offers a project that has no request, and nothing that is not in the list", () => {
    const select = projectSelect(["binone", "empty"]);
    expect(select.items.map((item) => item.value)).toContain("empty");
    expect(select.items.map((item) => item.value)).not.toContain("ghost");
    expect(projectSelect([]).items.map((item) => item.label)).toEqual(["全対象"]);
  });

  it("never gives an item an empty value", () => {
    const select = projectSelect(["", "binone"]);
    expect(select.items.map((item) => item.value)).toEqual([select.all, "binone"]);
  });

  it("keeps the all value apart from the projects' names", () => {
    expect(allProjectsValue(["binone"])).toBe("__all__");
    const taken = ["__all__", "__all___", "binone"];
    const select = projectSelect(taken);
    expect(taken).not.toContain(select.all);
    expect(new Set(select.items.map((item) => item.value)).size).toBe(select.items.length);
    expect(projectFromSelect("__all__", select.all)).toBe("__all__");
    expect(projectFromSelect(select.all, select.all)).toBeNull();
  });

  it("turns the all value into no project, and back", () => {
    const { all } = projectSelect(["binone"]);
    expect(projectFromSelect("binone", all)).toBe("binone");
    expect(projectFromSelect(all, all)).toBeNull();
    expect(projectFromSelect("", all)).toBeNull();
    expect(projectFromSelect(undefined, all)).toBeNull();
    expect(projectToSelect(null, all)).toBe(all);
    expect(projectToSelect("", all)).toBe(all);
    expect(projectToSelect("binone", all)).toBe("binone");
  });

  it("goes back to every item when 全対象 is chosen again", () => {
    const rows = [{ project: "binone" }, { project: "bantou" }];
    const { all } = projectSelect(["binone", "bantou"]);
    expect(filterByProject(rows, projectFromSelect("binone", all))).toHaveLength(1);
    expect(filterByProject(rows, projectFromSelect(all, all))).toHaveLength(2);
  });
});

describe("the choice in effect", () => {
  it("is the chosen project while it is listed", () => {
    expect(effectiveProject("binone", ["bantou", "binone"])).toBe("binone");
  });
  it("is null (全対象) when the project is not listed any more", () => {
    expect(effectiveProject("ghost", ["bantou", "binone"])).toBeNull();
  });
  it("is null when the list is empty (could not be read)", () => {
    expect(effectiveProject("binone", [])).toBeNull();
  });
  it("is null when nothing is chosen", () => {
    expect(effectiveProject(null, ["binone"])).toBeNull();
    expect(effectiveProject("", ["binone"])).toBeNull();
  });
});
