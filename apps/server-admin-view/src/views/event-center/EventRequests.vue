<script setup lang="ts">
import { computed, ref, watch, onUnmounted } from "vue";
import { useI18n } from "vue-i18n";
import { ChevronRight, ArrowLeft } from "lucide-vue-next";
import { Button } from "@/components/ui/button";
import TraceIdLink from "@/components/TraceIdLink.vue";
import DetailFieldsGrid from "@admin-shared/components/common/DetailFieldsGrid.vue";
import { formatDateTimeSafe } from "@admin-shared/utils/formatDateTimeSafe";
import { GatewayLogsAPI } from "@/lib/api/gateway";
import type { GatewayLogEntry, SystemEventRecord } from "@/types";
import {
  buildGatewayLogDetailItems,
  buildGatewayLogDetailCopyText,
} from "../gateway-request-logs/gatewayRequestLogDetails";
import { contextRange, eventRequests } from "./eventRequests";

const props = defineProps<{ event: SystemEventRecord }>();
const { t, locale } = useI18n();
const label = (key: string) => t("admin.eventCenter.requests." + key);
const linked = computed(() => eventRequests(props.event));
const minutes = ref(5);
const range = computed(() =>
  contextRange(props.event.happened_at, minutes.value),
);
const rows = ref<GatewayLogEntry[]>([]);
const cursor = ref("");
const next = ref("");
const previous = ref<string[]>([]);
const loading = ref(false);
const failed = ref(false);
const unsupported = ref(false);
const entry = ref<GatewayLogEntry | null>(null);
const selected = ref("");
const selectedRow = ref("");
const pending = ref(false);
const detailFailed = ref(false);
const details = computed(() =>
  buildGatewayLogDetailItems(entry.value, t, String(locale.value)),
);
const emit = defineEmits<{ copyChange: [value: string | undefined] }>();
watch(
  details,
  (items) =>
    emit(
      "copyChange",
      entry.value ? buildGatewayLogDetailCopyText(items) : undefined,
    ),
  { immediate: true },
);
let listVersion = 0,
  detailVersion = 0;
async function load() {
  const version = ++listVersion;
  rows.value = [];
  next.value = "";
  failed.value = false;
  unsupported.value = false;
  if (!linked.value.ip || !range.value) {
    loading.value = false;
    return;
  }
  loading.value = true;
  try {
    const page = await GatewayLogsAPI.getEntries({
      ...range.value,
      client_ip: linked.value.ip,
      pagination: "cursor",
      limit: "20",
      cursor: cursor.value || undefined,
    });
    if (version !== listVersion) return;
    rows.value = page.items;
    next.value = page.has_more ? page.next_cursor : "";
  } catch (error) {
    if (version === listVersion) {
      failed.value = true;
      unsupported.value =
        (error as { response?: { status?: number } })?.response?.status === 501;
    }
  } finally {
    if (version === listVersion) loading.value = false;
  }
}
function reset() {
  previous.value = [];
  cursor.value = "";
  void load();
}
function page(forward: boolean) {
  if (forward) {
    previous.value.push(cursor.value);
    cursor.value = next.value;
  } else cursor.value = previous.value.pop() ?? "";
  void load();
}
function close() {
  detailVersion++;
  selected.value = "";
  selectedRow.value = "";
  entry.value = null;
  pending.value = false;
  detailFailed.value = false;
}
async function inspect(id: string, rowKey: string) {
  close();
  const version = detailVersion;
  selected.value = id;
  selectedRow.value = rowKey;
  pending.value = true;
  try {
    const page = await GatewayLogsAPI.getEntries({ trace_id: id });
    if (version === detailVersion) entry.value = page.items[0] ?? null;
  } catch {
    if (version === detailVersion) detailFailed.value = true;
  } finally {
    if (version === detailVersion) pending.value = false;
  }
}
watch(
  () => props.event.id,
  () => {
    close();
    if (minutes.value !== 5) minutes.value = 5;
    else reset();
  },
);
watch(minutes, reset, { immediate: true });
onUnmounted(() => {
  listVersion++;
  detailVersion++;
});
const groups = computed(() =>
  [
    { key: "trigger", items: [linked.value.trigger] },
    { key: "hits", items: linked.value.hits },
  ].filter((group) => group.items.length),
);
</script>
<template>
  <div class="mt-4 space-y-5 text-sm">
    <div v-if="entry" class="space-y-4">
      <Button variant="outline" size="sm" @click="close"
        ><ArrowLeft class="size-4" />{{ label("back") }}</Button
      >
      <TraceIdLink :trace-id="entry.trace_id || entry.waf_trace_id" />
      <DetailFieldsGrid :items="details" />
    </div>
    <div v-show="!entry" class="max-h-[58vh] space-y-5 overflow-y-auto pr-1">
      <section v-for="group in groups" :key="group.key" class="space-y-2">
        <h3 class="font-semibold">
          {{ label(group.key) }}
          <span v-if="group.key === 'hits'" class="text-muted-foreground"
            >({{ group.items.length }})</span
          >
        </h3>
        <div class="divide-y rounded-lg border">
          <div v-for="(row, i) in group.items" :key="i">
            <button
              class="request-row flex w-full flex-wrap items-center gap-2 p-3 text-left enabled:hover:bg-muted disabled:text-muted-foreground"
              :disabled="!row.id || pending"
              @click="inspect(row.id, group.key + i)"
            >
              <span class="text-xs text-muted-foreground">{{
                row.time ? formatDateTimeSafe(row.time) : "—"
              }}</span>
              <span class="min-w-0 flex-1 break-all font-mono text-xs"
                >{{ row.method }} {{ row.host
                }}{{ row.path || (!row.host ? row.id : "") }}</span
              >
              <span
                v-if="
                  group.key === 'hits' && row.id && row.id === linked.trigger.id
                "
                class="rounded bg-primary/10 px-2 py-1 text-xs text-primary"
                >{{ label("trigger") }}</span
              >
              <span>{{ row.status ?? "—" }}</span
              ><ChevronRight v-if="row.id" class="size-4" />
            </button>
            <p v-if="!row.id" class="px-3 pb-3 text-xs text-muted-foreground">
              {{ label("missing") }}
            </p>
            <div
              v-else-if="
                selected === row.id && selectedRow === group.key + i && !entry
              "
              role="status"
              class="px-3 pb-3 text-muted-foreground"
            >
              {{
                pending
                  ? t("common.loading")
                  : label(detailFailed ? "failed" : "unavailable")
              }}
              <Button
                v-if="!pending"
                size="sm"
                variant="ghost"
                @click="inspect(row.id, group.key + i)"
                >{{ label("retry") }}</Button
              >
            </div>
          </div>
        </div>
      </section>
      <section class="space-y-2">
        <div class="flex flex-wrap items-center justify-between gap-2">
          <h3 class="font-semibold">
            {{ label("context") }}
            <span class="font-mono text-xs text-muted-foreground">{{
              linked.ip
            }}</span>
          </h3>
          <select
            v-if="linked.ip && range"
            v-model.number="minutes"
            :aria-label="label('context')"
            class="rounded-md border bg-background p-2 text-xs"
          >
            <option v-for="n in [1, 5, 15, 30, 60]" :key="n" :value="n">
              {{ t("admin.eventCenter.requests.minutes", { n }) }}
            </option>
          </select>
        </div>
        <p v-if="!linked.ip || !range" class="text-muted-foreground">
          {{ label("noIp") }}
        </p>
        <p v-else-if="loading" role="status">{{ t("common.loading") }}</p>
        <p v-else-if="failed" role="alert">
          {{ label(unsupported ? "upgrade" : "failed") }}
          <Button size="sm" variant="ghost" @click="reset">{{
            label("retry")
          }}</Button>
        </p>
        <p v-else-if="!rows.length" class="text-muted-foreground">
          {{ label("empty") }}
        </p>
        <div v-else class="divide-y rounded-lg border">
          <button
            v-for="(row, i) in rows"
            :key="i"
            class="request-row flex w-full items-center gap-2 p-3 text-left hover:bg-muted"
            @click="
              close();
              entry = row;
            "
          >
            <span class="text-xs text-muted-foreground">{{
              formatDateTimeSafe(row.time)
            }}</span>
            <span class="min-w-0 flex-1 break-all font-mono text-xs"
              >{{ row.method }} {{ row.host }}{{ row.path }}</span
            >
            <span
              v-if="
                linked.trigger.id &&
                (row.trace_id === linked.trigger.id ||
                  row.waf_trace_id === linked.trigger.id)
              "
              class="rounded bg-primary/10 px-2 py-1 text-xs text-primary"
              >{{ label("trigger") }}</span
            >
            <span>{{ row.status }}</span
            ><ChevronRight class="size-4" />
          </button>
        </div>
        <div v-if="previous.length || next" class="flex justify-end gap-2">
          <Button
            size="sm"
            variant="outline"
            :disabled="loading || !previous.length"
            @click="page(false)"
            >{{ t("common.previousPage") }}</Button
          >
          <Button
            size="sm"
            variant="outline"
            :disabled="loading || !next"
            @click="page(true)"
            >{{ t("common.nextPage") }}</Button
          >
        </div>
      </section>
    </div>
  </div>
</template>

<style scoped>
@media (max-width: 640px) {
  .request-row {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto auto auto;
    gap: 0.375rem;
  }
  .request-row > :nth-child(2) {
    grid-row: 2;
    grid-column: 1 / -1;
  }
  .request-row > svg {
    grid-column: 4;
    grid-row: 1;
  }
}
</style>
