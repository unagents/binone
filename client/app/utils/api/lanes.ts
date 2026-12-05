// The rows of the request list screen: read by `requestLanes` (no managed item); from a server that does not
// know it (an older one: GraphQL refuses the unknown field, which arrives as `unsupported`) by `requests`,
// giving the same rows. Any other failure is the failure of the list.
import type { RequestLaneRow, RequestSummary } from "~/types/binone";
import { isApiError } from "~/utils/api/errors";

export interface LaneSources {
  requestLanes: () => Promise<RequestLaneRow[]>;
  requests: () => Promise<RequestSummary[]>;
}

/** A row of `requests` as a row of the list of lanes (that list has no change for it: `null`). */
export function laneRowOfSummary(row: RequestSummary): RequestLaneRow {
  return { id: row.id, version: row.version, title: row.title, project: row.project, lane: row.lane, updatedMs: row.updatedMs, change: null };
}

export async function readLaneRows(api: LaneSources): Promise<RequestLaneRow[]> {
  try {
    return await api.requestLanes();
  } catch (error) {
    if (!isApiError(error) || error.kind !== "unsupported") throw error;
    return (await api.requests()).map(laneRowOfSummary);
  }
}
