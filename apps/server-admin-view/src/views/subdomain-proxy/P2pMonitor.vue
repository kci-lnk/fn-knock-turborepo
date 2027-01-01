<script setup lang="ts">
import { computed, ref, shallowRef, watch } from "vue";
import { useDocumentVisibility } from "@vueuse/core";
import { LoaderCircle, Radio, ArrowDownToLine, Gauge } from "lucide-vue-next";
import { useI18n } from "vue-i18n";
import { DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { CardTitle } from "@/components/ui/card";
import { gatewayP2pApi, type GatewayP2pStatus } from "@/lib/api/gateway-p2p";

import P2pStunSettings from "./P2pStunSettings.vue";
import { useP2pBytes } from "./p2p-display";
import { useP2pActivity } from "./useP2pActivity";
import { normalizeHostLike } from "./model";

const bytes = useP2pBytes();
const { t, te } = useI18n();
const base = "admin.subdomainProxy.p2p.monitor.";
const label = (key: string) => t(base + key);
const known = (key: string) => (te(base + key) ? label(key) : "—");
const shared = useP2pActivity();
const active = computed(() => shared?.open.value ?? true);
const selected = computed(() => shared?.selected.value);
const status = shallowRef<GatewayP2pStatus | null>();
const retry = ref(0);
const stats = computed(() =>
  status.value === undefined ? undefined : (status.value?.stats ?? null),
);
const current = computed(() =>
  stats.value?.applications?.find(
    (app) => normalizeHostLike(app.host) === selected.value?.host,
  ),
);
const visible = useDocumentVisibility();
const updated = ref("");
const rows = computed(() => {
  const all = stats.value?.connections ?? [];
  const host = selected.value?.host;
  return host ? all.filter((c) => normalizeHostLike(c.host) === host) : all;
});
const saved = computed(() =>
  selected.value
    ? rows.value.reduce((sum, row) => sum + row.direct_bytes, 0)
    : (stats.value?.direct_bytes ?? 0),
);
const isDirect = (state: string) => state === "direct" || state === "mixed";
const rate = computed(() =>
  selected.value
    ? (current.value?.direct_bytes_per_second ?? 0)
    : rows.value.reduce(
        (sum, r) => sum + (isDirect(r.state) ? r.direct_bytes_per_second : 0),
        0,
      ),
);
function showNumber(row: (typeof rows.value)[number]) {
  return (
    !row.user ||
    rows.value.some(
      (other) =>
        other.connection_no !== row.connection_no &&
        other.user === row.user &&
        other.host === row.host,
    )
  );
}
function time(ms: number) {
  return new Date(ms).toLocaleTimeString([], {
    hour12: false,
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}
function latency(us?: number | null) {
  if (us == null) return "—";
  return us < 100
    ? "< 0.1 ms"
    : (us / 1000).toFixed(us < 10000 ? 1 : 0) + " ms";
}
function applyStatus(next: GatewayP2pStatus | null) {
  status.value = next;
  shared?.updateSnapshot(next?.stats?.applications);
  updated.value = time(Date.now());
}
watch(
  [active, visible, retry],
  ([show, visibility], _, cleanup) => {
    status.value = undefined;
    updated.value = "";
    if (!show || visibility !== "visible") return;
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout> | undefined;
    cleanup(() => {
      controller.abort();
      clearTimeout(timer);
    });
    async function refresh() {
      const previous = status.value;
      const next = await gatewayP2pApi.get(controller.signal).catch(() => null);
      if (controller.signal.aborted) return;
      // A settings save can finish while an older poll is in flight.
      if (previous === status.value) applyStatus(next);
      timer = setTimeout(refresh, stats.value ? 2000 : 5000);
    }
    void refresh();
  },
  { immediate: true },
);
</script>

<template>
  <div class="flex items-center justify-between gap-2">
    <div class="grid min-w-0 gap-2 text-left" :class="{ 'pr-6': selected }">
      <component
        :is="selected ? DialogTitle : CardTitle"
        class="flex flex-wrap items-center gap-3"
      >
        <span
          v-if="selected"
          class="min-w-0 max-w-full truncate"
          :title="selected.host"
          >P2P · {{ selected.title }}</span
        >
        <template v-else>{{ label("title") }}</template>
        <span
          v-if="stats"
          class="inline-flex items-center gap-1.5 text-xs font-normal tabular-nums text-muted-foreground"
        >
          <span class="size-2 rounded-full bg-emerald-500" />{{
            label("refresh")
          }}
          · {{ updated }}
        </span>
      </component>
      <DialogDescription
        v-if="selected"
        :class="selected.host !== selected.title ? 'truncate' : 'sr-only'"
        >{{ selected.host }}</DialogDescription
      >
    </div>
    <P2pStunSettings
      v-if="!shared"
      :settings="status"
      @saved="applyStatus"
      @retry="retry++"
    />
  </div>
  <div
    v-if="stats === undefined"
    role="status"
    class="flex justify-center py-10"
  >
    <LoaderCircle class="size-5 animate-spin" :aria-label="label('loading')" />
  </div>
  <p
    v-else-if="!stats"
    role="status"
    class="rounded-md bg-muted p-6 text-center text-sm"
  >
    {{ label("offline") }}
  </p>
  <template v-else>
    <div
      class="grid grid-cols-3 divide-x rounded-lg border bg-muted/30 py-3 tabular-nums"
    >
      <div
        v-for="item in [
          selected
            ? [Radio, label('people'), current?.direct_users ?? 0]
            : [Radio, label('active'), stats.direct_streams],
          [Gauge, label('speed'), bytes(rate) + '/s'],
          [ArrowDownToLine, label(selected ? 'saved' : 'total'), bytes(saved)],
        ]"
        :key="String(item[1])"
        class="min-w-0 space-y-1 px-2 sm:px-5"
      >
        <div class="flex items-center gap-2 text-xs text-muted-foreground">
          <component :is="item[0]" class="hidden size-4 sm:block" />{{
            item[1]
          }}
        </div>
        <div class="text-sm font-semibold sm:text-xl">{{ item[2] }}</div>
      </div>
    </div>
    <div
      v-if="rows.length"
      class="divide-y overflow-hidden rounded-lg border text-sm tabular-nums"
    >
      <div
        class="monitor-grid hidden bg-muted/50 px-4 py-2 text-xs text-muted-foreground md:grid"
      >
        <span
          v-for="name in ['user', 'path', 'speed', 'rtt', 'saved', 'reason']"
          :key="name"
          >{{ label(name) }}</span
        >
      </div>
      <div
        v-for="row in rows"
        :key="row.connection_no"
        class="monitor-grid grid grid-cols-3 items-center gap-y-3 p-3 md:px-4"
      >
        <div class="col-span-2 min-w-0 md:col-span-1">
          <div class="flex items-baseline gap-1.5">
            <span class="truncate font-medium" :title="row.user">{{
              row.user || label("unnamed")
            }}</span>
            <span v-if="showNumber(row)" class="text-xs text-muted-foreground"
              >#{{ row.connection_no }}</span
            >
          </div>
          <p
            v-if="!selected"
            class="truncate text-xs text-muted-foreground"
            :title="row.host"
          >
            {{ row.host }}
          </p>
        </div>
        <span
          class="w-fit justify-self-end rounded-full px-2 py-1 text-xs font-medium md:justify-self-start"
          :class="
            row.state === 'direct'
              ? 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-400'
              : row.state === 'https' || row.state === 'mixed'
                ? 'bg-blue-500/10 text-blue-700 dark:text-blue-400'
                : 'bg-muted text-muted-foreground'
          "
        >
          {{ known("states." + row.state) }}
        </span>
        <div>
          <p class="text-xs text-muted-foreground md:hidden">
            {{ label("speed") }}
          </p>
          {{
            isDirect(row.state)
              ? bytes(row.direct_bytes_per_second) + "/s"
              : "—"
          }}
        </div>
        <div>
          <p class="text-xs text-muted-foreground md:hidden">
            {{ label("rtt") }}
          </p>
          {{ latency(row.rtt_us) }}
        </div>
        <div>
          <p class="text-xs text-muted-foreground md:hidden">
            {{ label("saved") }}
          </p>
          {{ bytes(row.direct_bytes) }}
        </div>
        <div
          class="col-span-3 flex-wrap items-center gap-x-2 text-xs md:col-span-1 md:block md:space-y-0.5"
          :class="row.reason ? 'flex' : 'hidden'"
        >
          <span class="sr-only md:hidden">{{ label("reason") }}</span>
          <span>{{ row.reason ? known("reasons." + row.reason) : "—" }}</span>
          <p v-if="row.reason" class="ml-auto text-muted-foreground">
            {{ time(row.changed_at_ms) }}
          </p>
        </div>
      </div>
    </div>
    <p v-else class="py-8 text-center text-sm text-muted-foreground">
      {{ label("empty") }}
    </p>
    <details
      v-if="!selected"
      class="space-y-1 text-xs leading-5 text-muted-foreground"
    >
      <summary class="w-fit cursor-pointer hover:text-foreground">
        {{ label("details") }}
      </summary>
      <p>
        {{
          t("admin.subdomainProxy.p2p.live", {
            ready: stats.ready_peers,
            active: stats.direct_streams,
            recovering: stats.takeover_streams,
          })
        }}
      </p>
      <p>
        {{
          t("admin.subdomainProxy.p2p.stats", {
            peers: stats.peers,
            direct: bytes(stats.direct_bytes),
            relay: bytes(stats.takeover_bytes),
            count: stats.takeovers,
          })
        }}
      </p>
      <p>{{ label("note") }}</p>
    </details>
  </template>
</template>

<style scoped>
@media (min-width: 768px) {
  .monitor-grid {
    grid-template-columns: minmax(0, 1.65fr) 1.05fr 1fr 0.85fr 1fr minmax(
        0,
        1.55fr
      );
    column-gap: 0.75rem;
  }
}
</style>
