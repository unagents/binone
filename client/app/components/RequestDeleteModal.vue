<script setup lang="ts">
// The confirmation of "delete this request". Nothing is sent until the user confirms. While the
// call is on its way the dialog cannot be closed and the button cannot be pressed again; a failure
// shows its reason and keeps the dialog open (nothing is resent by itself). The phases are the pure
// `stepDelete` of utils/requestDelete.ts.
import { toApiError } from "~/utils/api/errors";
import {
  DELETE_CONFIRM,
  canCloseDelete,
  canSendDelete,
  leavesOnClose,
  deleteConfirmation,
  stepDelete,
  type DeleteEvent,
  type DeletePhase,
  type DeleteTarget,
} from "~/utils/requestDelete";

const props = defineProps<{ target: DeleteTarget }>();
const emit = defineEmits<{
  close: [];
  /** The request was deleted. */
  deleted: [];
  /** The dialog was closed after "already gone": the screen showing this request leaves it. */
  gone: [];
  /** The request may be gone or half gone: read the list again. */
  settled: [];
}>();

const api = useApi();
const open = ref(true);
const state = ref<DeletePhase>(DELETE_CONFIRM);
const confirmation = computed(() => deleteConfirmation(props.target));
const canClose = computed(() => canCloseDelete(state.value));

watch(open, (value) => {
  if (value) return;
  if (leavesOnClose(state.value)) emit("gone");
  else emit("close");
});
// A way out of the screen is refused while the call is in flight: its answer is shown here.
onBeforeRouteLeave(() => canCloseDelete(state.value));

async function confirm() {
  const step = stepDelete(state.value, { type: "confirm" });
  state.value = step.state;
  if (!step.send) return;
  let event: DeleteEvent;
  try {
    await api.deleteRequest(props.target.id);
    event = { type: "succeeded" };
  } catch (error) {
    event = { type: "failed", error: toApiError(error) };
  }
  const done = stepDelete(state.value, event);
  state.value = done.state;
  if (done.emit === "deleted") emit("deleted");
  else if (done.state.phase === "failed" && done.state.settle) emit("settled");
}
</script>

<template>
  <UModal v-model:open="open" title="依頼の削除" :dismissible="canClose" :close="canClose" :ui="{ content: 'max-w-lg' }">
    <template #body>
      <div class="flex flex-col gap-3" data-testid="delete-modal">
        <p class="text-sm font-medium text-highlighted break-words" data-testid="delete-title">「{{ confirmation.title || "（題名なし）" }}」を削除します。</p>
        <p class="text-sm text-error" data-testid="delete-warning">{{ confirmation.warning }}</p>
        <p v-if="confirmation.changeNote" class="text-sm text-default" data-testid="delete-change">{{ confirmation.changeNote }}</p>
        <div v-if="state.phase === 'sending'" class="flex items-center gap-3" data-testid="delete-sending">
          <UIcon name="i-lucide-loader-circle" class="size-5 animate-spin text-primary" />
          <p class="text-xs text-muted">答えが返るまで、この画面は閉じられません。</p>
        </div>
        <div v-if="state.phase === 'failed'" class="flex flex-col gap-1 rounded-lg border border-error/50 bg-error/10 p-3" data-testid="delete-failed">
          <p class="text-sm font-medium text-highlighted" data-testid="delete-reason">{{ state.message }}</p>
          <p v-if="state.detail" class="text-xs break-words text-muted" data-testid="delete-detail">{{ state.detail }}</p>
        </div>
      </div>
    </template>
    <template #footer>
      <div class="flex w-full justify-end gap-2">
        <UButton color="neutral" variant="outline" size="sm" :disabled="!canClose" data-testid="delete-cancel" @click="open = false">{{ state.phase === "failed" ? "閉じる" : "取り消す" }}</UButton>
        <UButton v-if="state.phase !== 'failed'" color="error" size="sm" :loading="state.phase === 'sending'" :disabled="!canSendDelete(state)" data-testid="delete-confirm" @click="confirm">削除する</UButton>
      </div>
    </template>
  </UModal>
</template>
