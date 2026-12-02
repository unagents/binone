<script setup lang="ts">
// The frame of one artifact in the step area of the status screen: its name, the approval only when the
// screen says it is shown, and the operation that opens its preview. It decides nothing itself.
import { approvalText, type ApprovalShown } from "~/utils/requests";

defineProps<{ name: string; approval: ApprovalShown }>();
const emit = defineEmits<{ open: [] }>();
</script>

<template>
  <div class="rounded-lg border border-default p-3" data-testid="artifact-step">
    <div class="flex flex-wrap items-center gap-2">
      <span class="font-mono text-sm text-highlighted" data-testid="artifact-step-name">{{ name }}</span>
      <UBadge v-if="approval.shown" color="success" variant="subtle" size="sm" data-testid="artifact-step-approval">{{ approvalText(approval.approvedAt) }}</UBadge>
    </div>
    <UButton class="mt-2" size="sm" variant="outline" icon="i-lucide-eye" data-testid="artifact-step-open" @click="emit('open')">{{ name }} の preview を開く</UButton>
  </div>
</template>
