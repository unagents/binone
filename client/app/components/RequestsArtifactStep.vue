<script setup lang="ts">
// The frame of one document in the step area of the status screen: its name (with the capability beside it when it has one), the approval only when the
// screen says it is shown, and the operation that opens its preview. It decides nothing itself.
import { approvalText, type ApprovalShown } from "~/utils/requests";

const props = defineProps<{ name: string; capability?: string; approval: ApprovalShown }>();
const label = computed(() => (props.capability ? `${props.name}（${props.capability}）` : props.name));
const emit = defineEmits<{ open: [] }>();
</script>

<template>
  <div class="rounded-lg border border-default p-3" data-testid="artifact-step">
    <div class="flex flex-wrap items-center gap-2">
      <span class="font-mono text-sm text-highlighted" data-testid="artifact-step-name">{{ name }}</span>
      <span v-if="capability" class="font-mono text-xs text-muted" data-testid="artifact-step-capability">{{ capability }}</span>
      <UBadge v-if="approval.shown" color="success" variant="subtle" size="sm" data-testid="artifact-step-approval">{{ approvalText(approval.approvedAt) }}</UBadge>
    </div>
    <UButton class="mt-2" size="sm" variant="outline" icon="i-lucide-eye" data-testid="artifact-step-open" @click="emit('open')">{{ label }} の preview を開く</UButton>
  </div>
</template>
