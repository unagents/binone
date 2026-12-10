<script setup lang="ts">
// The preview of one document over the screen (named by its name and capability). Each time it opens it fetches the content again; what it
// shows is decided by previewView only, and the content is not kept once it closes.
import { toApiError } from "~/utils/api/errors";
import { previewView } from "~/utils/requests";

const props = defineProps<{ requestId: string; name: string; capability?: string }>();
const open = defineModel<boolean>("open", { required: true });
const api = useApi();

const pending = ref(false);
const data = ref<{ content: string } | null>(null);
const failure = ref<unknown>(null);
let ticket = 0;

async function fetchContent() {
  const mine = ++ticket;
  pending.value = true;
  data.value = null;
  failure.value = null;
  try {
    const got = await api.artifact(props.requestId, props.name, props.capability);
    if (mine === ticket) data.value = got;
  } catch (e) {
    if (mine === ticket) failure.value = e;
  } finally {
    if (mine === ticket) pending.value = false;
  }
}

watch(
  open,
  (isOpen) => {
    if (isOpen) void fetchContent();
    else {
      ticket++;
      pending.value = false;
      data.value = null;
      failure.value = null;
    }
  },
  { immediate: true },
);

const heading = computed(() => (props.capability ? `${props.name}（${props.capability}）` : props.name));
const view = computed(() => previewView({ pending: pending.value, data: data.value, error: failure.value }));
</script>

<template>
  <UModal v-model:open="open" :title="heading" :ui="{ content: 'max-w-3xl' }">
    <template #body>
      <div data-testid="artifact-preview">
        <p v-if="view.kind === 'loading'" class="text-sm text-muted" data-testid="artifact-preview-loading">中身を読み込んでいます…</p>
        <MarkdownView v-else-if="view.kind === 'content'" :source="view.text" />
        <ApiErrorAlert v-else :error="toApiError(view.error)" />
      </div>
    </template>
  </UModal>
</template>
