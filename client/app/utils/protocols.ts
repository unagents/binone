// The protocol (schema) choices of the request screen. No Vue here: the state is reported through a
// callback, so it can be run in a test. It never reads or writes the form's protocol: what the
// server lists is only what the select offers, and the value a request already has is kept.
import { toApiError, type ApiError } from "~/utils/api/errors";
import type { ArgsOf } from "~/utils/api/operations";
import type { ProtocolSchema } from "~/types/binone";

/** Which store's schemas to ask for: a request's own (`requestId`, which wins) or a project's. */
export type ProtocolContext = NonNullable<ArgsOf<"protocols">>;

export type ProtocolOptionsStatus = "idle" | "loading" | "ready" | "empty" | "failed";

export interface ProtocolOptionsState {
  status: ProtocolOptionsStatus;
  candidates: ProtocolSchema[];
  error: ApiError | null;
}

/**
 * Reads the candidates for a context. Every call to `load` / `reload` starts a new generation: the
 * answer (or failure) of an older one is dropped, and so is its end. Unlike `createLoader`, the
 * candidates of the earlier context are not kept when the context changes.
 */
export function createProtocolOptions(
  fetcher: (context: ProtocolContext) => Promise<ProtocolSchema[]>,
  onState: (state: ProtocolOptionsState) => void,
) {
  let generation = 0;
  let context: ProtocolContext | null = null;

  async function run(next: ProtocolContext): Promise<void> {
    const mine = ++generation;
    context = next;
    onState({ status: "loading", candidates: [], error: null });
    try {
      const candidates = await fetcher(next);
      if (mine !== generation) return;
      onState({ status: candidates.length === 0 ? "empty" : "ready", candidates, error: null });
    } catch (error) {
      if (mine !== generation) return;
      onState({ status: "failed", candidates: [], error: toApiError(error) });
    }
  }

  /** A new context (another project, another request): the earlier answers no longer count. */
  const load = (next: ProtocolContext) => run(next);
  /** The same context again (after a failure). Does nothing before the first `load`. */
  const reload = async () => {
    if (context !== null) await run(context);
  };
  /** The screen was left: answers still on the way are dropped. */
  const dispose = () => {
    generation++;
  };

  return { load, reload, dispose };
}

export interface ProtocolItem {
  label: string;
  /** The protocol name. The empty string is the "未設定" item. */
  value: string;
  description?: string;
  /** The current value is not among the candidates. */
  missing?: boolean;
}

export const PROTOCOL_UNSET_LABEL = "未設定";

/**
 * The items of the select: "未設定" (empties the protocol) first, then the candidates, then the
 * current value if it is not a candidate (as `withCurrent` does for the project and the kind). It
 * never moves the current value to a candidate.
 */
export function protocolItems(candidates: ProtocolSchema[], current: string): ProtocolItem[] {
  const items: ProtocolItem[] = [{ label: PROTOCOL_UNSET_LABEL, value: "" }];
  for (const schema of candidates) {
    items.push({ label: schema.name, value: schema.name, ...(schema.description ? { description: schema.description } : {}) });
  }
  if (current !== "" && !candidates.some((c) => c.name === current)) {
    items.push({ label: `${current}（候補に無い現在の値）`, value: current, missing: true });
  }
  return items;
}

/** A select item cannot have an empty string as its value, so the "未設定" item has this one in the select. */
export const PROTOCOL_UNSET_VALUE = "__protocol_unset__";

/** The items as the select takes them: the empty value becomes `PROTOCOL_UNSET_VALUE`. */
export function protocolSelectItems(items: ProtocolItem[]): ProtocolItem[] {
  return items.map((item) => (item.value === "" ? { ...item, value: PROTOCOL_UNSET_VALUE } : item));
}

/** What the select shows for the form's protocol. */
export function protocolToSelect(protocol: string): string {
  return protocol === "" ? PROTOCOL_UNSET_VALUE : protocol;
}

/** The form's protocol for what the select gave: the empty string for "未設定". */
export function protocolFromSelect(value: string | null | undefined): string {
  return value === null || value === undefined || value === PROTOCOL_UNSET_VALUE ? "" : value;
}
