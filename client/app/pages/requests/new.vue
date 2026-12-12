<script setup lang="ts">
import { toApiError, type ApiError } from "~/utils/api/errors";
import type { MissingSource, Request, ServerInfo } from "~/types/binone";
import {
  addTag,
  baseFromRequest,
  canStartEditing,
  describeEditUnreadable,
  describeOpenFailure,
  emptyForm,
  formFromRequest,
  formatDateTime,
  saveOnce,
  sameForm,
  submitProblems,
  describeSaveTarget,
  type DraftBase,
  type DraftForm,
} from "~/utils/requests";
import { callNative } from "~/utils/api/transport";
import { applyHeld, newChat, resetChat, sendMessage } from "~/utils/assist";
import { requestRoute } from "~/utils/routes";
import { validateProjectName } from "~/utils/settings";
import { createProtocolOptions, protocolFromSelect, protocolItems, protocolSelectItems, protocolToSelect, type ProtocolOptionsState } from "~/utils/protocols";

// One screen for a new request and for a draft being edited (`/requests/new?id=<id>`). The version
// read is kept and sent back on every save; a request that moved on is a conflict the user settles.
const route = useRoute();
const router = useRouter();
const api = useApi();
const { load: loadProjectChoices } = useProjectFilter();

const form = reactive<DraftForm>(emptyForm());
const base = ref<DraftBase | null>(null);
const lane = ref("draft");
const savedForm = ref<DraftForm>(emptyForm());
const savedAt = ref<number | null>(null);
const loadedId = computed(() => (typeof route.query.id === "string" && route.query.id !== "" ? route.query.id : null));

// Whether the delete button shows is the server's answer (`requestOperations`); a request that is not saved yet has none.
const { load: loadDeletable, canDelete, unsupported: deleteUnsupported } = useDeletable();
const deleting = ref(false);
watch(() => base.value?.id, (id) => { if (id) void loadDeletable([id]); }, { immediate: true });
const deleteTarget = computed(() => (base.value ? { id: base.value.id, title: savedForm.value.title, change: base.value.change ?? null, lane: lane.value } : null));
function deleted() {
  deleting.value = false;
  void navigateTo("/requests");
}

const projects = ref<string[]>([]);
const kinds = ref<string[]>([]);
const loading = ref(true);
const loadError = ref<ApiError | null>(null);
const optionsError = ref<ApiError | null>(null);
const actionError = ref<ApiError | null>(null);
const conflict = ref(false);
const busy = ref<"save" | "submit" | "reload" | "overwrite" | null>(null);
const problems = ref<string[]>([]);
const tagText = ref("");
// The body is written as text; the preview shows it formatted (raw HTML, images and links are not shown as such).
const previewing = ref(false);

// The conversation with the assistant lives as long as this screen shows this request: leaving the
// screen drops it, and so does moving to another request (see loadAll). Its session id is kept here.
const chat = reactive(newChat());
const chatEnabled = computed(() => editable.value && !loading.value && !loadError.value);
function onChatSend(text: string) {
  void sendMessage(chat, form, text, (message, draft, sessionId) => callNative("assist_send", { message, draft, sessionId }));
}

function onChatApplyHeld(lineId: number) {
  applyHeld(chat, form, lineId);
}

const dirty = computed(() => !sameForm(form, savedForm.value));
const editable = computed(() => lane.value === "draft");
const stateText = computed(() => {
  if (savedAt.value === null) return base.value ? "保存済み" : "未保存";
  return `${dirty.value ? "変更あり ・ " : ""}保存済み ${formatDateTime(savedAt.value)}`;
});

function apply(request: Request) {
  Object.assign(form, formFromRequest(request));
  savedForm.value = formFromRequest(request);
  base.value = baseFromRequest(request);
  lane.value = request.lane;
}

// Where a save goes (the server says), shown small at the edge. Not knowing it is not an error here.
const info = ref<ServerInfo | null>(null);
const storeText = computed(() => describeSaveTarget(info.value));
const bodyUnreadable = computed(() => base.value?.bodyUnreadable === true);
// Why the body cannot be read: asked of the status record, only when it cannot. Not getting it is not an error here.
const bodySources = ref<MissingSource[]>([]);
const bodyUnreadableText = computed(() => describeEditUnreadable(bodySources.value));

async function loadOptions() {
  optionsError.value = null;
  try {
    info.value = await api.serverInfo();
  } catch {
    info.value = null;
  }
  try {
    projects.value = await api.projects();
  } catch (e) {
    optionsError.value = toApiError(e);
  }
  try {
    kinds.value = (await api.settings()).settings.kinds;
  } catch (e) {
    optionsError.value ??= toApiError(e);
  }
}

async function loadRequest(id: string) {
  loadError.value = null;
  try {
    const request = await api.request(id);
    apply(request);
    bodySources.value = [];
    if (bodyUnreadable.value) {
      try {
        bodySources.value = (await api.requestDetail(id)).missing_sources;
      } catch {
        bodySources.value = [];
      }
    }
  } catch (e) {
    loadError.value = toApiError(e);
  }
}

// The protocol choices are the schemas of the store the request is kept in. They only fill the select:
// a fetch (ready, empty or failed) never changes `form.protocol`, so a protocol already on the request stays.
const protocolState = ref<ProtocolOptionsState>({ status: "idle", candidates: [], error: null });
const protocolOptions = createProtocolOptions((context) => api.protocols(context), (state) => (protocolState.value = state));
onBeforeUnmount(() => protocolOptions.dispose());
/** A request that exists is asked by its id (the server finds its store); a new one by its project. */
function loadProtocols() {
  void protocolOptions.load(base.value ? { requestId: base.value.id } : { project: form.project });
}
// Another project for a new request. (A request that exists keeps its store, and while a screen is being
// read the project is only being set.)
watch(() => form.project, () => {
  if (!loading.value && !base.value) loadProtocols();
});

async function loadAll(id: string | null) {
  loading.value = true;
  // A new conversation for the request now shown.
  resetChat(chat);
  // Another request (or none): what the form held is dropped, not carried over.
  Object.assign(form, emptyForm());
  savedForm.value = emptyForm();
  base.value = null;
  bodySources.value = [];
  lane.value = "draft";
  savedAt.value = null;
  actionError.value = null;
  conflict.value = false;
  problems.value = [];
  await Promise.all([loadOptions(), id ? loadRequest(id) : Promise.resolve()]);
  loading.value = false;
  // A request that exists but could not be read has no base: asking by the (empty) project could list the default store.
  if (!(id && loadError.value)) loadProtocols();
}

onMounted(() => void loadAll(loadedId.value));

// `?id=` changed to another request, or was cleared. Saving a new request sets `?id=` to the id
// just saved (`base` already has it), which is not a change of request and must not reload.
watch(loadedId, (id) => {
  if (id !== (base.value?.id ?? null)) void loadAll(id);
});

const projectItems = computed(() => withCurrent(projects.value, form.project));
const kindItems = computed(() => withCurrent(kinds.value, form.kind));
const protocolChoices = computed(() => protocolSelectItems(protocolItems(protocolState.value.candidates, form.protocol)));
function withCurrent(list: string[], current: string) {
  return (current !== "" && !list.includes(current) ? [...list, current] : list).map((v) => ({ label: v, value: v }));
}

function fail(e: unknown) {
  const error = toApiError(e);
  conflict.value = error.kind === "conflict";
  actionError.value = conflict.value ? null : error;
}

/** Saves the draft; returns the saved request, or null when it failed (the reason is on screen). */
async function save(versionOverride?: number): Promise<Request | null> {
  actionError.value = null;
  conflict.value = false;
  try {
    // Sent once. A failure, an unknown outcome included, is shown and the input stays as typed.
    const done = await saveOnce(api.saveDraft, form, base.value, savedForm.value, versionOverride);
    Object.assign(form, done.form);
    savedForm.value = done.saved;
    base.value = done.base;
    lane.value = done.request.lane;
    savedAt.value = Date.now();
    if (loadedId.value !== done.request.id) await router.replace({ path: "/requests/new", query: { id: done.request.id } });
    return done.request;
  } catch (e) {
    fail(e);
    return null;
  }
}

async function onSave() {
  if (busy.value) return;
  busy.value = "save";
  await save();
  busy.value = null;
}

const submitOpen = ref(false);
const submitChange = ref("");
const submitChangeError = ref<string>();
function onSubmit() {
  if (busy.value) return;
  problems.value = submitProblems(form, base.value);
  if (problems.value.length) return;
  submitChange.value = base.value?.change ?? "";
  submitChangeError.value = undefined;
  submitOpen.value = true;
}

async function confirmSubmit() {
  if (busy.value) return;
  if (!submitChange.value.trim()) { submitChangeError.value = "change 名を入力してください"; return; }
  submitChangeError.value = undefined;
  problems.value = submitProblems(form, base.value);
  if (problems.value.length) return;
  busy.value = "submit";
  const saved = !base.value || dirty.value ? await save() : { id: base.value.id, version: base.value.version };
  if (saved) {
    try {
      await navigateTo(requestRoute(await api.submitRequest(saved.id, saved.version, submitChange.value.trim())));
    } catch (e) {
      fail(e);
    }
  }
  busy.value = null;
}

/** Take the server's version in place of the edits. */
async function onReread() {
  if (!base.value || busy.value) return;
  busy.value = "reload";
  actionError.value = null;
  conflict.value = false;
  try {
    apply(await api.request(base.value.id));
  } catch (e) {
    fail(e);
  }
  busy.value = null;
}

/** Save the edits over what the server has now: the newest version is read first, then sent. */
async function onOverwrite() {
  if (!base.value || busy.value) return;
  busy.value = "overwrite";
  try {
    const latest = await api.request(base.value.id);
    // What this screen knows of the body stays as it was: the answer may say "unreadable" for a body it holds.
    base.value = { id: latest.id, version: latest.version, change: latest.change, bodyUnreadable: base.value.bodyUnreadable };
    if (latest.lane !== "draft") {
      lane.value = latest.lane;
      conflict.value = false;
      actionError.value = { kind: "conflict", detail: "依頼はもう draft ではありません（上書きできません）" };
    } else {
      await save();
    }
  } catch (e) {
    fail(e);
  }
  busy.value = null;
}

function onTagKeydown(event: KeyboardEvent) {
  if (event.key !== "Enter" || event.isComposing || event.keyCode === 229) return;
  event.preventDefault();
  form.tags = addTag(form.tags, tagText.value);
  tagText.value = "";
}

// A project made from the choices.
const newProject = ref("");
const projectOpen = ref(false);
const projectError = ref<string>();
const projectActionError = ref<ApiError | null>(null);
const creating = ref(false);
async function createProject() {
  if (creating.value) return;
  projectError.value = validateProjectName(newProject.value, projects.value) ?? undefined;
  if (projectError.value) return;
  creating.value = true;
  projectActionError.value = null;
  try {
    const name = await api.createProject(newProject.value.trim());
    projects.value = await api.projects();
    void loadProjectChoices();
    form.project = name;
    newProject.value = "";
    projectOpen.value = false;
  } catch (e) {
    projectActionError.value = toApiError(e);
  } finally {
    creating.value = false;
  }
}
</script>

<template>
  <div class="flex h-full min-h-0">
    <div class="min-w-0 flex-1 overflow-y-auto">
      <ScreenFrame :title="base ? '依頼の編集' : '依頼の登録'" description="作業指示を Markdown で書きます。「途中保存」と「todo 化」は別の操作です。" wide>
        <template #actions>
          <UButton v-if="base && canDelete(base.id)" color="error" variant="outline" size="sm" icon="i-lucide-trash-2" data-testid="delete-request" @click="deleting = true">削除</UButton>
          <span class="text-xs text-muted" data-testid="save-state">{{ stateText }}</span>
          <UButton color="neutral" variant="outline" size="sm" :disabled="!editable || !!loadError" :loading="busy === 'save'" data-testid="save" @click="onSave">途中保存</UButton>
          <UButton size="sm" :disabled="!editable || !!loadError" :loading="busy === 'submit'" data-testid="submit" @click="onSubmit">todo 化</UButton>
        </template>

        <UnsupportedNotice v-if="deleteUnsupported && base" what="依頼の削除" />
        <RequestDeleteModal v-if="deleting && deleteTarget" :key="deleteTarget.id" :target="deleteTarget" @close="deleting = false" @gone="deleted" @deleted="deleted" @settled="base && loadDeletable([base.id])" />
        <p v-if="storeText" class="text-xs text-muted" data-testid="save-target">{{ storeText }}</p>
        <p v-if="loading" class="text-sm text-muted" data-testid="loading">読み込んでいます…</p>
        <UAlert v-if="loadError && !canStartEditing(loadError)" color="warning" variant="subtle" :title="describeOpenFailure(loadError).title" :description="describeOpenFailure(loadError).reason" data-testid="open-failed" />
        <ApiErrorAlert v-if="loadError" :error="loadError" />
        <ApiErrorAlert v-if="optionsError" :error="optionsError" />

        <template v-if="!loading && !loadError">
          <UAlert v-if="!editable" color="warning" variant="subtle" title="この依頼は draft ではないので編集できません" data-testid="not-draft">
            <template #description>
              <NuxtLink :to="requestRoute({ id: base?.id ?? '', lane: lane })" class="underline">依頼の状況を開く</NuxtLink>
            </template>
          </UAlert>

          <UAlert v-if="conflict" color="warning" variant="subtle" title="他の操作と重なりました" data-testid="conflict">
            <template #description>
              <p>読み込んだ後に、この依頼が別の所で更新されました。サーバーの内容を読み直すと、ここでの変更は失われます。上書きすると、ここでの内容がサーバーの内容に替わります。</p>
              <div class="mt-2 flex gap-2">
                <UButton size="xs" color="neutral" variant="outline" :loading="busy === 'reload'" data-testid="conflict-reload" @click="onReread">読み直す</UButton>
                <UButton size="xs" color="warning" :loading="busy === 'overwrite'" data-testid="conflict-overwrite" @click="onOverwrite">上書き</UButton>
              </div>
            </template>
          </UAlert>
          <ApiErrorAlert v-if="actionError" :error="actionError" keeps-input />
          <UAlert v-if="problems.length" color="warning" variant="subtle" title="todo 化の前に確かめてください" data-testid="problems">
            <template #description>
              <ul class="list-disc pl-5"><li v-for="p in problems" :key="p">{{ p }}</li></ul>
            </template>
          </UAlert>

          <fieldset :disabled="!editable" class="flex min-w-0 flex-col gap-4">
            <UInput v-model="form.title" size="xl" class="w-full" placeholder="タイトル" aria-label="タイトル" data-testid="title" />

            <div class="grid grid-cols-[repeat(auto-fill,minmax(200px,1fr))] gap-x-4 gap-y-3 border-b border-default pb-4">
              <UFormField label="プロジェクト" :error="projectError">
                <USelect v-model="form.project" :items="projectItems" placeholder="選んでください" class="w-full" data-testid="project" />
                <UButton type="button" variant="link" size="xs" class="px-0" data-testid="project-new-toggle" @click="projectOpen = !projectOpen">新しいプロジェクトを作る</UButton>
                <form v-if="projectOpen" class="mt-1 flex gap-1" data-testid="project-new" @submit.prevent="createProject">
                  <UInput v-model="newProject" size="sm" class="min-w-0 flex-1" placeholder="プロジェクトの名前" autocomplete="off" data-testid="project-new-name" />
                  <UButton type="submit" size="sm" :loading="creating">作る</UButton>
                </form>
                <ApiErrorAlert v-if="projectActionError" class="mt-1" :error="projectActionError" />
              </UFormField>
              <UFormField label="種別">
                <USelect v-model="form.kind" :items="kindItems" placeholder="選んでください" class="w-full" data-testid="kind" />
              </UFormField>
              <UFormField label="protocol">
                <USelect :model-value="protocolToSelect(form.protocol)" :items="protocolChoices" placeholder="選んでください" class="w-full" data-testid="protocol" @update:model-value="(v: string) => (form.protocol = protocolFromSelect(v))" />
                <p v-if="protocolState.status === 'loading'" class="mt-1 text-xs text-muted" data-testid="protocol-loading">protocol の一覧を読み込んでいます…</p>
                <p v-else-if="protocolState.status === 'empty'" class="mt-1 text-xs text-muted" data-testid="protocol-empty">利用可能な protocol がありません</p>
                <div v-else-if="protocolState.status === 'failed' && protocolState.error" class="mt-1" data-testid="protocol-error">
                  <ApiErrorAlert :error="protocolState.error" />
                  <UButton type="button" size="xs" color="neutral" variant="outline" class="mt-1" data-testid="protocol-reload" @click="protocolOptions.reload()">再取得</UButton>
                </div>
              </UFormField>
              <UFormField label="タグ">
                <div class="flex min-h-8 flex-wrap items-center gap-1 rounded-md border border-default px-2 py-1">
                  <UBadge v-for="t in form.tags" :key="t" variant="subtle" size="sm" class="gap-1" data-testid="tag">
                    {{ t }}
                    <button type="button" :aria-label="`${t} を外す`" class="opacity-70 hover:opacity-100" @click="form.tags = form.tags.filter((x) => x !== t)">×</button>
                  </UBadge>
                  <input v-model="tagText" class="min-w-16 flex-1 bg-transparent text-sm outline-none" placeholder="追加…" aria-label="タグを追加" data-testid="tag-input" @keydown="onTagKeydown">
                </div>
              </UFormField>
            </div>

            <UAlert v-if="bodyUnreadable" color="warning" variant="subtle" :title="bodyUnreadableText" data-testid="body-unreadable">
              <template #description>
                <p>本文は空ではなく、読めていません。題名と管理項目は編集して保存できます。保存しても本文は送らないので、今の本文は書き換わりません。</p>
              </template>
            </UAlert>
            <template v-else>
              <div class="flex items-center gap-2">
                <UButton type="button" size="xs" :variant="previewing ? 'outline' : 'solid'" color="neutral" data-testid="body-edit" @click="previewing = false">書く</UButton>
                <UButton type="button" size="xs" :variant="previewing ? 'solid' : 'outline'" color="neutral" data-testid="body-preview-toggle" @click="previewing = true">プレビュー</UButton>
              </div>
              <div v-if="previewing" class="min-h-48 rounded-md border border-default p-3" data-testid="body-preview">
                <MarkdownView v-if="form.body.trim() !== ''" :source="form.body" />
                <p v-else class="text-sm text-muted">（本文なし）</p>
              </div>
              <UTextarea v-else v-model="form.body" :rows="14" autoresize class="w-full" placeholder="作業指示を Markdown で書く" aria-label="作業指示（Markdown）" data-testid="body" />
            </template>
          </fieldset>
        </template>
      </ScreenFrame>
    </div>
    <UModal v-model:open="submitOpen" title="todo にする" :dismissible="!busy" :close="!busy">
      <template #body>
        <UFormField label="change 名" :error="submitChangeError" help="例: add-request-search">
          <UInput v-model="submitChange" :disabled="!!busy || !!base?.change" class="w-full" autocomplete="off" data-testid="todo-change" />
        </UFormField>
        <ApiErrorAlert v-if="actionError" :error="actionError" keeps-input />
        <UAlert v-if="conflict" color="warning" title="依頼が更新されています。キャンセルして読み直してください" />
      </template>
      <template #footer>
        <UButton color="neutral" variant="outline" :disabled="!!busy" @click="submitOpen = false">キャンセル</UButton>
        <UButton :loading="busy === 'submit'" data-testid="todo-confirm" @click="confirmSubmit">todo にする</UButton>
      </template>
    </UModal>
    <RequestsAgentPane title="依頼作成支援エージェント" :chat="chat" :enabled="chatEnabled" @send="onChatSend" @apply-held="onChatApplyHeld" />
  </div>
</template>
