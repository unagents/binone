// A stand-in for the native side with sample data, for drawing the screens where Tauri's
// `invoke` does not exist (a headless browser). It is switched on only by building with
// `NUXT_PUBLIC_SAMPLE_DATA=1` (see plugins/sample.client.ts); a normal build never loads it.
// It follows the same contract as the native side: operation name + arguments in, a value or an
// `ApiError` out, and it refuses a name that is not in the allowlist.
import { OPERATION_NAMES, type OperationName } from "~/utils/api/operations";
import type { ApiError, ApiErrorKind } from "~/utils/api/errors";
import type {
  ArtifactEntry,
  LaneDef,
  MissingSource,
  Notification,
  Request,
  RequestDetail,
  RequestFilter,
  RequestLaneRow,
  RequestSummary,
  SettingsView,
  SubmitCheck,
  ProtocolSchema,
} from "~/types/binone";
import type { NativeCall } from "~/utils/api/transport";
import { MANUAL_COMMAND, type UpdateCheck, type UpdateOutcome } from "~/utils/update";

const MINUTE = 60_000;

function fail(kind: ApiErrorKind, detail: string, reason?: string): never {
  throw { kind, detail, ...(reason ? { reason } : {}) } satisfies ApiError;
}

function lanes(): LaneDef[] {
  return [
    { name: "draft", label: "下書き" },
    { name: "todo", label: "todo" },
    { name: "plan", label: "準備" },
    { name: "doing", label: "作業中" },
    { name: "done", label: "完了" },
    { name: "archived", label: "保管" },
  ];
}

export interface SampleOptions {
  /** Every operation but `serverInfo` fails with this kind (to see the failure screens). */
  failWith?: ApiErrorKind;
  now?: number;
  /** What the version check finds (`?sample-update=latest|available|manual|unknown`). */
  update?: SampleUpdate;
}

export type SampleUpdate = "latest" | "available" | "manual" | "unknown";
export const SAMPLE_UPDATES: readonly SampleUpdate[] = ["latest", "available", "manual", "unknown"];

function sampleCheck(kind: SampleUpdate): UpdateCheck {
  const current = "0.2.0";
  if (kind === "available") return { state: "available", current, latest: "0.3.0", method: { kind: "brew" } };
  if (kind === "manual") return { state: "available", current, latest: "0.3.0", method: { kind: "manual", reason: "no_brew" } };
  if (kind === "unknown") return { state: "unknown", current, reason: "tap unagents/tap は更新できませんでした（git pull が終了 code 1 で失敗しました）" };
  return { state: "up_to_date", current, latest: current };
}

/** The sample server refuses a key at this address (as outside the range the server allows). */
export const SAMPLE_OUTSIDE_RANGE_HOST = "192.0.2.4";
/** The sample server does not accept the key held when it is asked to connect to this address. */
export const SAMPLE_KEY_REJECTED_HOST = "192.0.2.1";

export function createSampleServer(options: SampleOptions = {}): NativeCall {
  const now = options.now ?? Date.now();
  let nextId = 100;
  // "docs" has no request, so the project filter shows an empty screen for it.
  const projects = ["binone", "bantou", "memory", "docs"];
  const requests: Request[] = [
    sample("req_1", "依頼の一覧の見た目を整える", "binone", "feature", ["ui"], "doing", now - 5 * MINUTE),
    sample("req_2", "通知の帯の表示時間を決める", "binone", "task", [], "todo", now - 60 * MINUTE),
    sample("req_3", "memory の検索を速くする", "memory", "feature", ["perf", "search"], "plan", now - 3 * 60 * MINUTE),
    sample("req_4", "設定の画面の文言", "binone", "task", ["ui"], "draft", now - 26 * 60 * MINUTE),
    // The body is kept in openspec-mcp, which cannot show it: the screens say so, with the reason.
    { ...sample("req_5", "bantou の接続を見直す", "bantou", "feature", [], "done", now - 3 * 24 * 60 * MINUTE), body: null, bodyMissing: true },
    // Requests with a change, for the artifact area (each set below by id).
    { ...sample("req_6", "通知の既読を同期する", "binone", "feature", [], "doing", now - 10 * MINUTE), change: "sync-read-marks" },
    { ...sample("req_7", "依頼の検索に絞り込みを足す", "binone", "feature", [], "doing", now - 20 * MINUTE), change: "add-request-filter" },
    { ...sample("req_8", "設定の保存先を選べるようにする", "binone", "feature", [], "plan", now - 30 * MINUTE), change: "choose-save-target" },
    { ...sample("req_9", "memory の索引を作り直す", "memory", "feature", [], "plan", now - 40 * MINUTE), change: "rebuild-memory-index" },
    { ...sample("req_10", "bantou の報告の形を揃える", "bantou", "feature", [], "doing", now - 50 * MINUTE), change: "align-report-shape" },
    // Made outside binone, with no frontmatter: its managed items are empty (not "unreadable").
    { ...sample("req_11", "外で作った依頼（frontmatter なし）", "", "", [], "todo", now - 70 * MINUTE), body: "frontmatter の無い本文です。" },
    // Requests with a change whose documents are all there, in steps, of an unknown kind, or not readable.
    { ...sample("req_12", "全ての文書が揃った依頼", "binone", "feature", [], "doing", now - 80 * MINUTE), change: "all-documents-done" },
    { ...sample("req_13", "文書が順に出てくる依頼", "binone", "feature", [], "plan", now - 90 * MINUTE), change: "documents-in-steps" },
    { ...sample("req_14", "知らない語と名の文書がある依頼", "binone", "feature", [], "plan", now - 100 * MINUTE), change: "unknown-words" },
    { ...sample("req_15", "状態を読めなかった依頼", "binone", "feature", [], "plan", now - 110 * MINUTE), change: "status-unreadable" },
    { ...sample("req_16", "一部の文書を取り出せなかった依頼", "binone", "feature", [], "plan", now - 120 * MINUTE), change: "one-document-unreadable" },
    { ...sample("req_17", "中身の取得が失敗する文書がある依頼", "binone", "feature", [], "doing", now - 130 * MINUTE), change: "content-fails" },
  ];
  // The schemas of each store, and the requests kept in a store other than the one their project shows.
  const schema = (name: string, description: string | null, artifacts: string[], source: string | null): ProtocolSchema => ({ name, description, artifacts, source });
  const schemasOf: Record<string, ProtocolSchema[]> = {
    binone: [
      schema("spec-driven", "proposal・specs・design・tasks の順に仕様を書く", ["proposal", "specs", "design", "tasks"], "package"),
      schema("minimal", "proposal と tasks だけの軽い流れ", ["proposal", "tasks"], "project"),
    ],
    bantou: [
      schema("spec-driven", "proposal・specs・design・tasks の順に仕様を書く", ["proposal", "specs", "design", "tasks"], "package"),
      schema("review-first", null, ["review", "proposal"], null),
      schema("report-only", "報告だけを書く", ["report"], "user"),
    ],
    memory: [
      schema("spec-driven", "proposal・specs・design・tasks の順に仕様を書く", ["proposal", "specs", "design", "tasks"], "package"),
      schema("index-rebuild", "索引の作り直し用の流れ", ["proposal", "design"], "project"),
    ],
  };
  const DEFAULT_STORE = "binone";
  /** Shown under project bantou, kept in the store of memory (the project in the frontmatter does not move the store). */
  const storeOf: Record<string, string> = { req_10: "memory" };
  // The version is the update time; a change moves it on, even within one millisecond.
  let lastTick = 0;
  const touch = (r: Request) => {
    lastTick = Math.max(Date.now(), lastTick + 1, r.version + 1);
    r.updatedMs = lastTick;
    r.version = lastTick;
  };
  const entry = (status: string, approval: ArtifactEntry["approval"] = { state: "none" }, name = "proposal", capability?: string): ArtifactEntry => ({
    name,
    ...(capability === undefined ? {} : { capability }),
    status,
    present: status === "done",
    approval,
  });
  const approvedOn: ArtifactEntry["approval"] = { state: "approved", approved_at: "2026-12-01" };
  const capA = "ui/page/sample-list";
  const capB = "tools/sample/show";
  /** The artifacts of the requests with a change; every other request has none. */
  const artifactsOf: Record<string, ArtifactEntry[]> = {
    req_6: [entry("done")],
    req_7: [entry("done", { state: "approved", approved_at: "2026-12-01" })],
    req_8: [entry("ready")],
    req_9: [],
    req_10: [entry("done")],
    req_12: [entry("done", approvedOn), entry("done", approvedOn, "design"), entry("done", { state: "none" }, "tasks"), entry("done", approvedOn, "specs", capA), entry("done", { state: "none" }, "specs", capB)],
    req_13: [entry("done"), entry("ready", undefined, "design"), entry("blocked", undefined, "tasks"), entry("blocked", undefined, "specs")],
    req_14: [entry("done"), entry("pending", undefined, "design"), entry("done", undefined, "notes")],
    req_15: [],
    req_16: [entry("done"), entry("done", undefined, "design")],
    req_17: [entry("done"), entry("done", undefined, "design"), entry("done", undefined, "specs", capA)],
  };
  /** Rows of an artifact that could not be read. */
  const artifactRows: Record<string, MissingSource[]> = {
    req_9: [{ item: "artifact", artifact: "proposal", service: "open_spec", kind: "external_unavailable", detail: "connection refused (127.0.0.1:47700)", reason: "unavailable" }],
    // The status could not be read: the row has no name.
    req_15: [{ item: "artifact", service: "open_spec", kind: "external_unavailable", detail: "openspec-mcp answered, but its status could not be read", reason: "unreadable" }],
    // The capability of a specs file could not be taken out: the row has the name only.
    req_16: [{ item: "artifact", artifact: "specs", service: "open_spec", kind: "external_unavailable", detail: "a specs file with no capability", reason: "unreadable" }],
  };
  /** The content of the documents, after their frontmatter (the server takes it off), by request, name and capability. */
  const doc = (title: string) => `## ${title}\n\nこれは見本の文書です。\n\n- 一つ目の項目\n- 二つ目の項目\n`;
  const contentOf: Record<string, string> = {
    "req_6|proposal|": "## Why\n\n通知を別の端末で読んでも、既読にならない。\n\n## What Changes\n\n- 既読の印を server に保存し、各端末が読む。\n",
    "req_7|proposal|": "## Why\n\n依頼が増え、一覧から探しにくい。\n\n## What Changes\n\n- 依頼の一覧に、レーンとタグで絞り込む操作を足す。\n",
    "req_12|proposal|": doc("全ての文書が揃った依頼: 理由"),
    "req_12|design|": doc("全ての文書が揃った依頼: 作り方"),
    "req_12|tasks|": doc("全ての文書が揃った依頼: 作業"),
    [`req_12|specs|${capA}`]: doc("全ての文書が揃った依頼: 一覧の仕様"),
    [`req_12|specs|${capB}`]: doc("全ての文書が揃った依頼: 表示の仕様"),
    "req_13|proposal|": doc("文書が順に出てくる依頼: 理由"),
    "req_14|proposal|": doc("知らない語と名の文書がある依頼: 理由"),
    "req_14|notes|": doc("知らない名の文書"),
    "req_16|proposal|": doc("一部の文書を取り出せなかった依頼: 理由"),
    "req_16|design|": doc("一部の文書を取り出せなかった依頼: 作り方"),
    "req_17|proposal|": doc("中身の取得が失敗する文書がある依頼: 理由"),
    [`req_17|specs|${capA}`]: doc("中身の取得が失敗する文書がある依頼: 仕様"),
  };
  function readContent(id: string, ref: string, capability: unknown) {
    const cap = typeof capability === "string" ? capability : "";
    if (id === "req_10" || (id === "req_17" && ref === "design")) fail("external_unavailable", "openspec-mcp could not read the document (show failed)");
    const text = contentOf[`${id}|${ref}|${cap}`];
    if (text === undefined) fail("not_found", "no artifact in the sample data");
    return { artifact_ref: ref, content: text };
  }
  const settings: SettingsView = {
    settings: { lanes: lanes(), kinds: ["feature", "task", "bug"], scheduler_interval_secs: 30, bantou_endpoint: null, memory_endpoint: null },
    allowed_ranges: ["192.168.0.0/24"],
    allowed_origins: ["tauri://localhost"],
    listen_port: 47610,
  };
  const notifications: Notification[] = [
    { id: 1, source_session: "worker-1", summary: "どの案で進めますか", request_id: "req_1", question_id: "q_1", at_ms: now - 2 * MINUTE },
    { id: 2, source_session: null, summary: "定期処理が終わりました", request_id: null, question_id: null, at_ms: now - 40 * MINUTE },
  ];

  function laneRow(r: Request): RequestLaneRow {
    return { id: r.id, version: r.version, title: r.title, project: r.project, lane: r.lane, updatedMs: r.updatedMs, change: r.change };
  }

  function summary(r: Request): RequestSummary {
    return { id: r.id, version: r.version, title: r.title, project: r.project, kind: r.kind, tags: r.tags, lane: r.lane, currentStep: r.lane === "doing" ? "実装" : null, updatedMs: r.updatedMs, change: r.change };
  }

  const deletableLane = (lane: string) => lane === "draft" || lane === "todo";

  function find(id: string): Request {
    return requests.find((r) => r.id === id) ?? fail("not_found", `request ${id}`);
  }

  function filtered(filter: RequestFilter | null | undefined): RequestSummary[] {
    const f = filter ?? {};
    let rows = requests.filter(
      (r) =>
        (!f.project || r.project === f.project) &&
        (!f.kinds?.length || f.kinds.includes(r.kind)) &&
        (!f.tags?.length || r.tags.some((t) => f.tags?.includes(t))),
    );
    const order = f.orderBy ?? "UPDATED_DESC";
    rows = [...rows].sort((a, b) =>
      order === "UPDATED_ASC" ? a.updatedMs - b.updatedMs : order === "PROJECT_ASC" ? a.project.localeCompare(b.project) : order === "PROJECT_DESC" ? b.project.localeCompare(a.project) : b.updatedMs - a.updatedMs,
    );
    return rows.map(summary);
  }

  function detail(r: Request): RequestDetail {
    return {
      request: { id: r.id, title: r.title, project: r.project, kind: r.kind, tags: r.tags, protocol: r.protocol, change_ref: r.change, lane: r.lane, body: r.bodyMissing ? null : r.body, body_missing: r.bodyMissing, version: r.version, updated_ms: r.updatedMs },
      lane: r.lane,
      steps: [],
      waits: [],
      intakes: [],
      allowed_operations: r.lane === "draft" ? ["save_draft", "submit_request", "delete_request"] : r.lane === "todo" ? ["delete_request"] : [],
      history: [],
      missing_sources: r.bodyMissing
        ? [{ item: "body", service: "open_spec", kind: "external_unavailable", detail: "openspec-mcp has no tool that reads the body of a requirement", reason: "show_unsupported" }]
        : [...(artifactRows[r.id] ?? [])],
      external_notes: [],
      artifacts: [...(artifactsOf[r.id] ?? [])],
    };
  }

  /** What the server's judgment says about a draft (title, project, protocol must be set). */
  function judge(id: string, version: unknown): SubmitCheck {
    const refuse = (code: NonNullable<SubmitCheck["code"]>, missing: string[] = [], message: string = code): SubmitCheck => ({ id, ok: false, code, missing, message });
    const current = requests.find((r) => r.id === id);
    if (!current) return refuse("not_found");
    if (current.lane !== "draft") return refuse("not_draft");
    if (current.version !== version) return refuse("version_conflict");
    const missing = [current.title.trim() === "" ? "title" : "", current.project.trim() === "" ? "project" : "", current.protocol ? "" : "protocol"].filter(Boolean);
    return missing.length > 0 ? refuse("incomplete", missing, `request ${id} cannot become a todo yet: missing ${missing.join(", ")}`) : { id, ok: true, code: null, missing: [], message: "" };
  }

  const operations: Record<OperationName, (args: Record<string, unknown>) => unknown> = {
    serverInfo: () => ({ version: "sample", contentBackend: "requirement", contentSupported: true, contentMissingTools: [], contentDetail: null }),
    requestLanes: () => [...requests].sort((a, b) => b.updatedMs - a.updatedMs).map(laneRow),
    requests: (a) => filtered(a.filter as RequestFilter | null | undefined),
    request: (a) => find(String(a.id)),
    requestDetail: (a) => detail(find(String(a.id))),
    artifact: (a) => readContent(String(a.requestId), String(a.artifactRef), a.capability),
    conversation: () => null,
    notifications: (a) => notifications.slice(0, typeof a.limit === "number" ? a.limit : undefined),
    projects: () => [...projects],
    settings: () => structuredClone(settings),
    agentMcpConfig: () => ({ path: "/mcp", transport: "http", port: 47610, auth: "bearer" }),
    saveDraft: (a) => {
      const id = typeof a.id === "string" ? a.id : null;
      if (id === null) {
        const created = sample(`req_${nextId++}`, String(a.title ?? ""), String(a.project ?? ""), String(a.kind ?? ""), (a.tags as string[] | undefined) ?? [], "draft", Date.now());
        created.body = String(a.body ?? "");
        created.protocol = typeof a.protocol === "string" && a.protocol !== "" ? a.protocol : null;
        touch(created);
        requests.push(created);
        return created;
      }
      const current = find(id);
      if (current.version !== a.version) fail("conflict", "version moved on");
      // A title or a body that is not given is left as it is.
      Object.assign(current, { title: typeof a.title === "string" ? a.title : current.title, body: typeof a.body === "string" ? a.body : current.body, project: String(a.project ?? ""), kind: String(a.kind ?? ""), tags: (a.tags as string[] | undefined) ?? [], protocol: typeof a.protocol === "string" && a.protocol !== "" ? a.protocol : null });
      touch(current);
      return current;
    },
    submitRequest: (a) => {
      const current = find(String(a.id));
      if (current.version !== a.version) fail("conflict", "version moved on");
      if (current.lane !== "draft") fail("conflict", "not a draft");
      Object.assign(current, { lane: "todo", ...(typeof a.change === "string" ? { change: a.change.trim() } : {}) });
      touch(current);
      return current;
    },
    checkSubmitRequest: (a) => judge(String(a.id), a.version),
    submitRequests: (a) => {
      const items = (a.items as { id: string; version: number; change?: string }[] | undefined) ?? [];
      if (items.length === 0) fail("invalid_input", "no items");
      const results = items.map((item) => judge(item.id, item.version));
      if (!results.every((r) => r.ok)) return { ok: false, results, requests: [] };
      const done = items.map((item) => {
        const current = find(item.id);
        Object.assign(current, { lane: "todo", ...(item.change ? { change: item.change.trim() } : {}) });
        touch(current);
        return current;
      });
      return { ok: true, results, requests: done };
    },
    decideApproval: () => [],
    answerQuestion: () => true,
    createProject: (a) => {
      const name = String(a.name ?? "").trim();
      if (name === "") fail("invalid_input", "empty name");
      if (!projects.includes(name)) projects.push(name);
      return name;
    },
    updateSettings: (a) => {
      const next = a.settings as SettingsView["settings"];
      if (next.lanes[0]?.name !== "draft") fail("invalid_input", "the first lane must be `draft`");
      settings.settings = structuredClone(next);
      return structuredClone(settings);
    },
    registerConversation: () => true,
    // Like the server: only a draft or a todo may be deleted; a deleted request is gone from every list.
    requestOperations: (a) => {
      const ids = Array.isArray(a.ids) ? (a.ids as string[]) : null;
      return requests.filter((r) => !ids || ids.includes(r.id)).map((r) => ({ id: r.id, allowedOperations: deletableLane(r.lane) ? ["delete_request"] : [] }));
    },
    // Like the server: the request id decides the store (it wins over the project); no project is the default store.
    protocols: (a) => {
      const id = typeof a.requestId === "string" ? a.requestId : null;
      const project = typeof a.project === "string" ? a.project.trim() : "";
      const store = id !== null ? (storeOf[find(id).id] ?? find(id).project) : project;
      return (schemasOf[store] ?? schemasOf[DEFAULT_STORE] ?? []).map((s) => structuredClone(s));
    },
    deleteRequest: (a) => {
      const r = find(String(a.id));
      if (!deletableLane(r.lane)) fail("conflict", `request ${r.id} is ${r.lane}`, "not_deletable");
      requests.splice(requests.indexOf(r), 1);
      return { id: r.id, title: r.title, change: r.change, localRowsCleared: true };
    },
  };

  // What the native side saves: the address, and whether a key is held with it.
  const saved = { host: "127.0.0.1", port: null as number | null, key: true };
  const connectedAt = (host: string, port: number | null) => ({ host, port, version: "sample" });
  const addressOf = (a?: Record<string, unknown>) => ({ host: String(a?.host ?? "127.0.0.1"), port: (a?.port as number | null | undefined) ?? null });

  return async (command, args) => {
    switch (command) {
      case "default_port":
        return 47610;
      case "restore":
        if (!saved.key) return { state: "none" };
        return { state: "connected", ...connectedAt(saved.host, saved.port) };
      case "connect": {
        // The key's connection: fetches a key and replaces the one held.
        const { host, port } = addressOf(args);
        if (host === SAMPLE_OUTSIDE_RANGE_HOST) fail("forbidden", "POST /key: 403");
        Object.assign(saved, { host, port, key: true });
        return connectedAt(host, port);
      }
      case "change_address": {
        // The usual connection: the key that is held goes to the new address; no key is fetched.
        const { host, port } = addressOf(args);
        if (!saved.key || host === SAMPLE_KEY_REJECTED_HOST) fail("unauthorized", "POST /graphql: 401");
        Object.assign(saved, { host, port });
        return connectedAt(host, port);
      }
      case "forget_connection":
        saved.key = false;
        return null;
      case "check_update":
        return sampleCheck(options.update ?? "latest");
      case "run_update":
        // With Homebrew in the sample (`available`), an update that went through but could not refresh the tap.
        if (options.update === "available") {
          return { state: "finished", ok: true, code: 0, step: "brew upgrade --cask binone", output: "==> Upgrading 1 outdated package\nbinone 0.2.0 -> 0.3.0", timed_out: false, note: "tap unagents/tap は更新できませんでした（git pull が終了 code 1 で失敗しました）。" } satisfies UpdateOutcome;
        }
        // Without Homebrew in the sample, the screen shows the manual way.
        return { state: "manual", reason: "no_brew", command: MANUAL_COMMAND, url: "https://github.com/unagents/binone/releases/latest" } satisfies UpdateOutcome;
      case "assist_send": {
        // A canned answer: the words "題名" / "本文" in the message make it give a new title / body.
        const message = String(args?.message ?? "");
        return {
          state: "answer",
          reply: `（見本）「${message}」を受け取りました。`,
          title: message.includes("題名") ? "見本の題名" : null,
          body: message.includes("本文") ? "# 見本の本文\n\n見本の文です。" : null,
          session_id: "sample-session",
        };
      }
      case "restart_app":
      case "open_release_page":
        return null;
      case "api_call": {
        const op = String(args?.op);
        if (!(OPERATION_NAMES as readonly string[]).includes(op)) fail("invalid_input", "unknown operation");
        if (options.failWith && op !== "serverInfo") fail(options.failWith, "sample failure");
        const raw = args?.args;
        const handler = operations[op as OperationName];
        // A copy, as the real answer is: what the screen holds must not change behind its back.
        return structuredClone(handler((typeof raw === "object" && raw !== null ? raw : {}) as Record<string, unknown>));
      }
      default:
        return fail("internal", `unknown command ${command}`);
    }
  };
}

function sample(id: string, title: string, project: string, kind: string, tags: string[], lane: string, updatedMs: number): Request {
  return { id, version: updatedMs, title, body: "", bodyMissing: false, project, kind, tags, protocol: null, change: null, lane, updatedMs };
}
