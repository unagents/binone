<script setup lang="ts">
import {
  artifactArea,
  canEditDraft,
  currentStep,
  describeArtifactUnreadable,
  describeBodyUnreadable,
  describeMissingSource,
  formatDateTime,
  historySourceName,
  isDetailBodyUnreadable,
  laneShown,
  managedView,
  newestFirst,
  statusList,
  stepStatusText,
  titleState,
  visibleHistory,
} from "~/utils/requests";
import { requestRoute } from "~/utils/routes";
import { SCREEN_UNSUPPORTED } from "~/utils/unsupported";
import type { DeleteTarget } from "~/utils/requestDelete";

const route = useRoute();
const api = useApi();
const id = computed(() => String(route.params.id));

const { data, error, loading, reload } = useScreenData(async () => {
  const [detail, lanes] = await Promise.all([api.requestDetail(id.value), api.settings().then((v) => v.settings.lanes).catch(() => null)]);
  return { detail, lanes };
});

// Whether the delete button shows is the server's answer (`requestOperations`), read apart from the detail.
const { load: loadDeletable, canDelete, unsupported: deleteUnsupported } = useDeletable();
watch(id, (value) => void loadDeletable([value]), { immediate: true });
const deleting = ref<DeleteTarget | null>(null);
function refresh() {
  void reload();
  void loadDeletable([id.value]);
}
function askDelete() {
  const d = detail.value;
  if (d) deleting.value = { id: id.value, title: d.request.title ?? "", change: d.request.change_ref ?? null, lane: d.lane ?? "" };
}
function deleted() {
  deleting.value = null;
  void navigateTo("/requests");
}

const detail = computed(() => data.value?.detail ?? null);
const history = computed(() => newestFirst(visibleHistory(detail.value?.history ?? [])));
const steps = computed(() => [...(detail.value?.steps ?? [])].sort((a, b) => a.position - b.position));
const current = computed(() => currentStep(detail.value?.steps ?? []));
const missing = computed(() => (detail.value?.missing_sources ?? []).map(describeMissingSource));
const area = computed(() => (detail.value ? artifactArea(detail.value) : null));
const documents = computed(() => area.value?.documents ?? []);
// The list of the artifacts' states: one item per entry of the answer, the word as it is.
const statusItems = computed(() => (detail.value ? statusList(detail.value) : []));
const itemKey = (item: { name: string; capability?: string }) => `${item.name}|${item.capability ?? ""}`;
const itemLabel = (item: { name: string; capability?: string }) => (item.capability ? `${item.name}（${item.capability}）` : item.name);
// The artifact area's sentences besides the documents: could not be read (with the cause, a warning), not there
// yet (with the status word as it is), no change, or no artifact yet.
const areaNotes = computed(() => {
  const a = area.value;
  if (!a) return [];
  if (a.noField) return [{ key: "no-field", warn: true, text: describeArtifactUnreadable(null) }];
  const notes = a.unreadable.map((row, i) => ({ key: `unreadable-${i}`, warn: true, text: describeArtifactUnreadable(row) }));
  for (const item of a.absent) notes.push({ key: `absent-${itemKey(item)}`, warn: false, text: `${itemLabel(item)} はまだありません（状態: ${item.status}）。` });
  if (a.unset) notes.push({ key: "unset", warn: false, text: "change が未記入のため、成果物はありません。" });
  if (a.empty) notes.push({ key: "empty", warn: false, text: "成果物はまだありません。" });
  return notes;
});
// One preview for every frame and card; the screen holds the one document that is open (none: closed).
const openDocument = ref<{ name: string; capability?: string } | null>(null);
const previewOpen = computed({
  get: () => openDocument.value !== null,
  set: (v: boolean) => {
    if (!v) openDocument.value = null;
  },
});
function openPreview(item: { name: string; capability?: string }) {
  openDocument.value = { name: item.name, capability: item.capability };
}
// When the open document is no longer there, close the preview so it does not open by itself when it comes back.
watch(documents, (list) => {
  const open = openDocument.value;
  if (open && !list.some((d) => itemKey(d) === itemKey(open))) openDocument.value = null;
});
const bodyUnreadable = computed(() => (detail.value ? isDetailBodyUnreadable(detail.value) : false));
const bodyUnreadableText = computed(() => describeBodyUnreadable(detail.value?.missing_sources));
const managed = computed(() => (detail.value ? managedView(detail.value) : null));
const laneName = computed(() => (detail.value ? laneShown(detail.value) : null));
const editable = computed(() => (detail.value ? canEditDraft(detail.value) : false));
</script>

<template>
  <div class="flex h-full min-h-0">
    <div class="min-w-0 flex-1 overflow-y-auto">
      <ScreenFrame :title="detail?.request.title || '依頼の状況'" description="依頼の中身、レーン、protocol の手順、履歴。" wide>
        <template #actions>
          <UButton color="neutral" variant="outline" size="sm" to="/requests">一覧へ</UButton>
          <UButton v-if="editable" size="sm" :to="requestRoute({ id, lane: detail?.lane ?? '' })" data-testid="edit-draft">登録の画面で編集</UButton>
          <UButton v-if="detail && canDelete(id)" color="error" variant="outline" size="sm" icon="i-lucide-trash-2" data-testid="delete-request" @click="askDelete">削除</UButton>
          <UButton color="neutral" variant="outline" size="sm" :loading="loading" data-testid="reload" @click="refresh">読み込み直す</UButton>
        </template>

        <p v-if="loading && !detail" class="text-sm text-muted" data-testid="loading">読み込んでいます…</p>
        <ApiErrorAlert v-if="error" :error="error" />

        <template v-if="detail">
          <section class="rounded-lg border border-default p-4" data-testid="request-fields">
            <div v-if="laneName" class="mb-3 flex flex-wrap items-center gap-2">
              <RequestsLaneBadge :lane="laneName" :lanes="data?.lanes" />
            </div>
            <p v-else class="mb-3 text-sm text-warning" data-testid="lane-unreadable">この依頼の状態（レーン）を読めませんでした。</p>
            <p v-if="titleState(detail.request.title) === 'unreadable'" class="mb-3 text-sm text-warning" data-testid="title-unreadable">タイトルを読めませんでした。</p>
            <p v-else-if="titleState(detail.request.title) === 'untitled'" class="mb-3 text-sm text-muted" data-testid="title-untitled">（無題）</p>
            <dl v-if="managed" class="grid grid-cols-[repeat(auto-fill,minmax(180px,1fr))] gap-x-4 gap-y-3 text-sm">
              <div><dt class="text-xs text-muted">プロジェクト</dt><dd :class="managed.project.kind === 'unreadable' ? 'text-warning' : 'text-default'" data-testid="managed-project">{{ managed.project.text }}</dd></div>
              <div><dt class="text-xs text-muted">種別</dt><dd :class="managed.kindItem.kind === 'unreadable' ? 'text-warning' : 'text-default'" data-testid="managed-kind">{{ managed.kindItem.text }}</dd></div>
              <div><dt class="text-xs text-muted">protocol</dt><dd :class="managed.protocol.kind === 'unreadable' ? 'text-warning' : 'text-default'" data-testid="managed-protocol">{{ managed.protocol.text }}</dd></div>
              <div>
                <dt class="text-xs text-muted">タグ</dt>
                <dd v-if="managed.tagsUnreadable" class="text-warning" data-testid="managed-tags">読めません</dd>
                <dd v-else class="flex flex-wrap gap-1" data-testid="managed-tags"><UBadge v-for="t in managed.tags" :key="t.text" variant="subtle" size="sm">{{ t.text }}</UBadge><span v-if="!managed.tags.length">—</span></dd>
              </div>
              <div><dt class="text-xs text-muted">更新</dt><dd class="text-default">{{ formatDateTime(detail.request.updated_ms) }}</dd></div>
            </dl>
            <div class="mt-4 border-t border-default pt-3 text-default" data-testid="request-body">
              <p v-if="bodyUnreadable" class="text-sm text-warning" data-testid="body-unreadable">{{ bodyUnreadableText }}</p>
              <MarkdownView v-else-if="detail.request.body" :source="detail.request.body" />
              <p v-else class="text-sm text-muted">（本文なし）</p>
            </div>
          </section>

          <UAlert
            v-if="missing.length"
            color="warning"
            variant="subtle"
            title="読み出せていない情報があります"
            data-testid="missing-sources"
          >
            <template #description>
              <p>空なのではなく、取得できていません。</p>
              <ul class="mt-1 space-y-1 text-xs">
                <li v-for="m in missing" :key="m.name" data-testid="missing-source"><b>{{ m.name }}</b>: {{ m.reason }}<span v-if="m.detail" class="ml-1 font-mono opacity-80">{{ m.detail }}</span></li>
              </ul>
            </template>
          </UAlert>

          <section class="rounded-lg border border-default p-4" data-testid="steps">
            <h2 class="mb-2 text-sm font-semibold text-highlighted">protocol の手順</h2>
            <p v-if="current" class="mb-2 text-xs text-muted" data-testid="current-step">今の手順: <b class="text-default">{{ current.key }}</b></p>
            <ol v-if="steps.length" class="space-y-1 text-sm">
              <li v-for="s in steps" :key="s.key" class="flex items-center gap-2" :data-status="s.status" data-testid="step">
                <span class="size-2 rounded-full" :class="s.status === 'done' ? 'bg-success' : s.status === 'active' ? 'bg-primary' : 'bg-muted'" />
                <span :class="s.status === 'active' ? 'text-highlighted' : 'text-default'">{{ s.key }}</span>
                <span class="text-xs text-muted">{{ stepStatusText(s.status) }}</span>
              </li>
            </ol>
            <p v-else class="text-sm text-muted" data-testid="steps-empty">
              {{ detail.request.protocol ? "サーバーが返した手順はありません。" : "protocol が決まっていないため、手順はありません。" }}
              <template v-if="missing.length">（読み出せていない情報があります）</template>
            </p>
          </section>

          <section v-if="statusItems.length" class="rounded-lg border border-default p-4" data-testid="artifact-statuses">
            <h2 class="mb-2 text-sm font-semibold text-highlighted">成果物の状態の一覧</h2>
            <ul class="space-y-1 text-sm">
              <li v-for="item in statusItems" :key="itemKey(item)" class="flex flex-wrap items-center gap-2" data-testid="artifact-status">
                <span class="font-mono text-default">{{ item.name }}</span>
                <span v-if="item.capability" class="font-mono text-xs text-muted">{{ item.capability }}</span>
                <UBadge variant="outline" size="sm" color="neutral" data-testid="artifact-status-word">{{ item.status }}</UBadge>
              </li>
            </ul>
          </section>

          <section v-if="documents.length" class="rounded-lg border border-default p-4" data-testid="artifact-steps">
            <h2 class="mb-2 text-sm font-semibold text-highlighted">openspec の成果物</h2>
            <div class="space-y-2">
              <RequestsArtifactStep v-for="d in documents" :key="itemKey(d)" :name="d.name" :capability="d.capability" :approval="d.approval" @open="openPreview(d)" />
            </div>
          </section>

          <section class="rounded-lg border border-default p-4" data-testid="history">
            <h2 class="mb-2 text-sm font-semibold text-highlighted">履歴（新しい順）</h2>
            <ul v-if="history.length" class="divide-y divide-default text-sm">
              <li v-for="(h, i) in history" :key="i" class="flex items-start gap-3 py-2" data-testid="history-entry">
                <span class="w-36 shrink-0 font-mono text-xs text-muted">{{ formatDateTime(h.at_ms) }}</span>
                <UBadge variant="outline" size="sm" color="neutral">{{ historySourceName(h) }}</UBadge>
                <span class="min-w-0 flex-1 text-default">{{ h.summary }}</span>
              </li>
            </ul>
            <p v-else class="text-sm text-muted" data-testid="history-empty">
              {{ missing.length ? "履歴を取り出せていません（上の読み出せていない情報を見てください）。" : "履歴はまだありません。" }}
            </p>
          </section>

          <UnsupportedNotice v-if="deleteUnsupported" what="依頼の削除" />
          <RequestDeleteModal v-if="deleting" :key="deleting.id" :target="deleting" @close="deleting = null" @gone="deleted" @deleted="deleted" @settled="refresh" />

          <UnsupportedNotice
            what="承認・修正の指示・質問への回答"
            :headline="SCREEN_UNSUPPORTED"
            missing="この画面からの操作（画面が未実装です。サーバーの操作はあります: 承認と修正の指示は decideApproval、質問への回答は answerQuestion）"
          />

          <section class="rounded-lg border border-default p-4" data-testid="artifacts">
            <h2 class="mb-2 text-sm font-semibold text-highlighted">成果物</h2>
            <div v-if="documents.length" class="flex gap-3 overflow-x-auto">
              <RequestsArtifactCard v-for="d in documents" :key="itemKey(d)" :name="d.name" :capability="d.capability" :approval="d.approval" @open="openPreview(d)" />
            </div>
            <p v-for="note in areaNotes" :key="note.key" class="mt-2 text-sm" :class="note.warn ? 'text-warning' : 'text-muted'" :data-testid="note.warn ? 'artifacts-missing' : 'artifacts-empty'">{{ note.text }}</p>
          </section>
          <RequestsArtifactPreview v-if="openDocument" v-model:open="previewOpen" :request-id="id" :name="openDocument.name" :capability="openDocument.capability" />
        </template>
      </ScreenFrame>
    </div>
    <RequestsAgentPane title="binone エージェント" />
  </div>
</template>
