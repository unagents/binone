// List-only rows from requestLanes. Never fall back to requests on an older
// server: that operation may fetch every requirement body with show.
import type { RequestLaneRow, RequestSummary } from "~/types/binone";

export interface LaneSources {
  requestLanes: () => Promise<RequestLaneRow[]>;
  /** Kept optional for callers migrating from the former fallback; never called. */
  requests?: () => Promise<RequestSummary[]>;
}

/** Project an already-listed summary without fetching a requirement body. */
export function laneRowOfSummary(row: RequestSummary): RequestLaneRow {
  return { id: row.id, version: row.version, title: row.title, project: row.project, lane: row.lane, updatedMs: row.updatedMs, change: row.change ?? null };
}

export async function readLaneRows(api: LaneSources): Promise<RequestLaneRow[]> {
  return await api.requestLanes();
}
