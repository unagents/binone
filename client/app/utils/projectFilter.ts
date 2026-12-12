// The choices of the project select in the header, and the value it stands on. Plain functions on plain data.
import { toApiError, type ApiError } from "~/utils/api/errors";

export const ALL_PROJECTS_LABEL = "全対象";

/**
 * The value of the "全対象" choice in the project select. A select item cannot have an empty
 * value, so "no project chosen" needs a value of its own, and it must not be the name of a project:
 * it is lengthened until no project has it.
 */
export function allProjectsValue(projects: readonly string[]): string {
  let value = "__all__";
  while (projects.includes(value)) value += "_";
  return value;
}

export interface ProjectSelect {
  /** The value that stands for "no project chosen". Never empty, never a project in `items`. */
  all: string;
  items: { label: string; value: string }[];
}

/** The project select: "all" first, then the projects (empty names are left out). */
export function projectSelect(projects: readonly string[]): ProjectSelect {
  const names = projects.filter((name) => name !== "");
  const all = allProjectsValue(names);
  return { all, items: [{ label: ALL_PROJECTS_LABEL, value: all }, ...names.map((name) => ({ label: name, value: name }))] };
}

/**
 * The choice that is in effect: the chosen project while it is among the choices, otherwise `null`
 * (全対象) — when the projects could not be read, or the project is no longer listed. The chosen
 * value itself is not touched, so it applies again when the list has it again.
 */
export function effectiveProject(project: string | null, projects: readonly string[]): string | null {
  return project !== null && project !== "" && projects.includes(project) ? project : null;
}

/** What the select shows for the filter's project: the "all" value when none is chosen. */
export function projectToSelect(project: string | null, all: string): string {
  return project === null || project === "" ? all : project;
}

/** The filter's project for what the select gave: `null` (not chosen) for the "all" value. */
export function projectFromSelect(value: string | null | undefined, all: string): string | null {
  return value === null || value === undefined || value === "" || value === all ? null : value;
}

export interface ProjectsRead {
  projects: string[];
  /** Why the list could not be read; the select then offers 全対象 only. */
  error: ApiError | null;
}

/** The list for the select: the server's, or none and the error when it could not be read. */
export async function readProjects(read: () => Promise<string[]>): Promise<ProjectsRead> {
  try {
    return { projects: await read(), error: null };
  } catch (e) {
    return { projects: [], error: toApiError(e) };
  }
}
