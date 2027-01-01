<script setup lang="ts">
import { computed } from "vue";
import { ChevronRight } from "lucide-vue-next";
import { useI18n } from "vue-i18n";
import type { HostMapping } from "@/types";
import { normalizeHostLike, getMappingDisplayTitle } from "./model";
import { useP2pActivity } from "./useP2pActivity";
import { useP2pBytes } from "./p2p-display";
const props = defineProps<{ mapping: HostMapping }>();
const activity = useP2pActivity();
const host = computed(() => normalizeHostLike(props.mapping.host));
const app = computed(() =>
  activity?.hosts.value.has(host.value)
    ? activity.snapshot.value?.get(host.value)
    : undefined,
);
const bytes = useP2pBytes();
const { t } = useI18n();
const label = computed(() =>
  app.value
    ? t("admin.subdomainProxy.p2p.monitor.summary", {
        count: app.value.direct_users,
        rate: bytes(app.value.direct_bytes_per_second),
      })
    : "",
);
function inspect(e: MouseEvent) {
  activity?.inspect(
    host.value,
    getMappingDisplayTitle(props.mapping),
    e.currentTarget as HTMLElement,
  );
}
</script>
<template>
  <button
    v-if="app"
    type="button"
    class="mt-0.5 flex min-h-6 max-w-full items-center gap-0.5 rounded text-xs font-medium tabular-nums text-emerald-700 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring dark:text-emerald-400"
    :title="label"
    :aria-label="host + ' · ' + label"
    aria-haspopup="dialog"
    @click.stop="inspect"
  >
    <span class="truncate">{{ label }}</span
    ><ChevronRight class="size-3 shrink-0" aria-hidden="true" />
  </button>
</template>
