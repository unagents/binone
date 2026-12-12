import { effectiveProject, projectFromSelect, projectSelect, projectToSelect, readProjects } from "~/utils/projectFilter";
import type { ApiError } from "~/utils/api/errors";

/**
 * The project filter shared by every screen: one choice (`null` is 全対象), kept in one place
 * so it survives a change of screen. It is not stored anywhere: a new start begins with 全対象.
 * The choices are the server's projects, read by `load`.
 */
export function useProjectFilter() {
  const project = useState<string | null>("binone-project-filter", () => null);
  const projects = useState<string[]>("binone-project-filter-projects", () => []);
  const error = useState<ApiError | null>("binone-project-filter-error", () => null);
  const api = useApi();

  const choices = computed(() => projectSelect(projects.value));
  /** The choice in effect (see `effectiveProject`): what the select shows and what the screens filter by. */
  const effective = computed(() => effectiveProject(project.value, projects.value));
  /** What the select shows, and the setter for what it gives. */
  const selected = computed({
    get: () => projectToSelect(effective.value, choices.value.all),
    set: (value: string | null | undefined) => {
      project.value = projectFromSelect(value, choices.value.all);
    },
  });

  async function load(): Promise<void> {
    const read = await readProjects(() => api.projects());
    projects.value = read.projects;
    error.value = read.error;
  }

  return { project, effective, projects, choices, selected, error, load };
}
