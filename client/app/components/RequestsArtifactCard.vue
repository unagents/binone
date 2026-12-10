<script setup lang="ts">
// The card of one document in the artifact area (its capability beside the name when it has one): the whole card is one button that opens its preview. The
// approval is shown only when the screen says so, in the same words as the frame.
import { approvalText, type ApprovalShown } from "~/utils/requests";

const props = defineProps<{ name: string; capability?: string; approval: ApprovalShown }>();
const label = computed(() => (props.capability ? `${props.name}（${props.capability}）` : props.name));
const emit = defineEmits<{ open: [] }>();
</script>

<template>
  <button
    type="button"
    class="flex w-48 shrink-0 flex-col items-start gap-2 rounded-lg border border-default p-3 text-left hover:bg-elevated"
    :aria-label="`${label} の preview を開く`"
    data-testid="artifact-card"
    @click="emit('open')"
  >
    <span class="flex items-center gap-1 font-mono text-sm text-highlighted"><UIcon name="i-lucide-file-text" />{{ name }}</span>
    <span v-if="capability" class="font-mono text-xs text-muted" data-testid="artifact-card-capability">{{ capability }}</span>
    <UBadge v-if="approval.shown" color="success" variant="subtle" size="sm" data-testid="artifact-card-approval">{{ approvalText(approval.approvedAt) }}</UBadge>
    <span class="text-xs text-muted">押すと中身を開きます</span>
  </button>
</template>
