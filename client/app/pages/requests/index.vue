<script setup lang="ts">
import { formatDateTime, relativeTime } from "~/utils/requests";
import { readLaneRows } from "~/utils/api/lanes";
import { requestRoute } from "~/utils/routes";
import { filterByProject } from "~/utils/swimlane";
import type { RequestLaneRow } from "~/types/binone";

const api = useApi();
// The project filter of the header: it only filters what was read, so changing it reads nothing again.
const { effective: project } = useProjectFilter();

// requestLanes uses list.status and list.store without fetching bodies.
// Unsupported servers surface an error instead of falling back to body reads.
// When settings cannot be read, the lane names are shown.
const { data, error, loading, reload } = useScreenData(async () => {
  const [rows, lanes] = await Promise.all([
    readLaneRows({ requestLanes: () => api.requestLanes() }),
    api.settings().then((v) => v.settings.lanes).catch(() => null),
  ]);
  return { rows, lanes };
});

const shownRows = computed(() => filterByProject(data.value?.rows ?? [], project.value));
const now = Date.now();

function open(row: RequestLaneRow) {
  void navigateTo(requestRoute(row));
}
</script>

<template>
  <div class="flex h-full min-h-0">
    <div class="min-w-0 flex-1 overflow-y-auto">
      <ScreenFrame title="依頼の一覧" description="依頼とその状態（レーン）。選ぶと依頼の状況（draft は登録の画面）を開きます。" wide>
        <template #actions>
          <UButton color="neutral" variant="outline" size="sm" :loading="loading" data-testid="reload" @click="reload">読み込み直す</UButton>
          <UButton size="sm" to="/requests/new" data-testid="new-request">依頼を登録</UButton>
        </template>

        <p v-if="loading && !data" class="text-sm text-muted" data-testid="loading">読み込んでいます…</p>
        <ApiErrorAlert v-if="error" :error="error" />
        <div v-if="data" class="overflow-x-auto rounded-lg border border-default">
          <table class="w-full min-w-[520px] text-left text-sm" data-testid="requests">
            <thead class="border-b border-default text-xs text-muted">
              <tr>
                <th class="px-4 py-2 font-medium">依頼</th>
                <th class="px-3 py-2 font-medium">プロジェクト</th>
                <th class="px-3 py-2 font-medium">状態</th>
                <th class="px-3 py-2 font-medium">change</th>
                <th class="px-3 py-2 font-medium">更新</th>
              </tr>
            </thead>
            <tbody class="divide-y divide-default">
              <tr
                v-for="row in shownRows"
                :key="row.id"
                class="cursor-pointer hover:bg-elevated/60"
                tabindex="0"
                data-testid="request-row"
                @click="open(row)"
                @keydown.enter="open(row)"
              >
                <td class="max-w-xs px-4 py-2.5">
                  <span class="block truncate text-highlighted">{{ row.title || "（無題）" }}</span>
                </td>
                <td class="px-3 py-2.5 text-default" data-testid="request-project">{{ row.project || "—" }}</td>
                <td class="px-3 py-2.5 whitespace-nowrap"><RequestsLaneBadge :lane="row.lane" :lanes="data.lanes" /></td>
                <td class="px-3 py-2.5 whitespace-nowrap text-default">{{ row.change || "—" }}</td>
                <td class="px-3 py-2.5 whitespace-nowrap text-xs text-muted" :title="formatDateTime(row.updatedMs)">{{ relativeTime(row.updatedMs, now) }}</td>
              </tr>
              <tr v-if="shownRows.length === 0">
                <td colspan="5" class="px-4 py-6 text-center text-muted" data-testid="requests-empty">{{ project ? "このプロジェクトの依頼はありません。" : "依頼はまだありません。" }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </ScreenFrame>
    </div>
    <RequestsAgentPane title="binone エージェント" />
  </div>
</template>
