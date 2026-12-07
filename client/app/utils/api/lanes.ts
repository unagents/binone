// List-only rows from requestLanes. Never fall back to requests on an older
// server: that operation may fetch every requirement body with show.
import type { RequestLaneRow } from "~/types/binone";

export interface LaneSources {
  requestLanes: () => Promise<RequestLaneRow[]>;
}

export async function readLaneRows(api: LaneSources): Promise<RequestLaneRow[]> {
  return await api.requestLanes();
}
