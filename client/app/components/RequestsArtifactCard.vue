<script setup lang="ts">
// The card of one artifact in the artifact area: the whole card is one button that opens its preview. The
// approval is shown only when the screen says so, in the same words as the frame.
import { approvalText, type ApprovalShown } from "~/utils/requests";

defineProps<{ name: string; approval: ApprovalShown }>();
const emit = defineEmits<{ open: [] }>();
</script>

<template>
  <button
    type="button"
    class="flex w-48 shrink-0 flex-col items-start gap-2 rounded-lg border border-default p-3 text-left hover:bg-elevated"
    :aria-label="`${name} の preview を開く`"
    data-testid="artifact-card"
    @click="emit('open')"
  >
    <span class="flex items-center gap-1 font-mono text-sm text-highlighted"><UIcon name="i-lucide-file-text" />{{ name }}</span>
    <UBadge v-if="approval.shown" color="success" variant="subtle" size="sm" data-testid="artifact-card-approval">{{ approvalText(approval.approvedAt) }}</UBadge>
    <span class="text-xs text-muted">押すと中身を開きます</span>
  </button>
</template>
