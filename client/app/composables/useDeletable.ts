import { toApiError } from "~/utils/api/errors";
import { NOT_DELETABLE, deletableFromError, deletableFromRows, type DeletableState } from "~/utils/requestDelete";

/**
 * Which requests the server lets the user delete (`requestOperations`). It is read apart from the
 * screen's own data, so a failure here never stops the screen: it only shows no button (and, for a
 * server that lacks the query, the notice). `load()` without ids reads every request.
 */
export function useDeletable() {
  const api = useApi();
  const state = shallowRef<DeletableState>(NOT_DELETABLE);
  let latest = 0;
  async function load(ids?: string[]) {
    const mine = ++latest;
    let next: DeletableState;
    try {
      next = deletableFromRows(await api.requestOperations(ids));
    } catch (error) {
      next = deletableFromError(toApiError(error));
    }
    if (mine === latest) state.value = next;
  }
  const canDelete = (id: string) => state.value.ids.has(id);
  const unsupported = computed(() => state.value.unsupported);
  return { load, canDelete, unsupported };
}
