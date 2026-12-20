<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import TimeSeriesChart, {
  type TimeSeriesChartSeries,
} from "@/components/charts/TimeSeriesChart.vue";
import { trafficAxis } from "./trafficAxis";

const props = defineProps<{
  series: readonly TimeSeriesChartSeries[];
  valueFormatter: (value: number) => string;
}>();
const { t } = useI18n();

// The API always orders ingress before egress, even after a locale change.
const hidden = ref<number | null>(null);
const visible = computed(() =>
  props.series.filter(
    (_, index) => props.series.length === 1 || hidden.value !== index,
  ),
);
const axis = computed(() => trafficAxis(visible.value));

function toggle(index: number) {
  // Tapping the last visible direction switches sides instead of hiding both.
  hidden.value = hidden.value === index ? null : index;
}
</script>

<template>
  <div class="flex h-full min-w-0 flex-col">
    <div class="flex shrink-0 items-center px-1 text-xs text-muted-foreground">
      <span class="mr-auto" aria-live="polite">{{ axis.unit }}</span>
      <template v-if="series.length > 1">
        <button
          v-for="(item, index) in series"
          :key="index"
          type="button"
          class="inline-flex min-h-11 cursor-pointer items-center gap-1.5 rounded-md px-2 hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring"
          :aria-pressed="hidden !== index"
          @click="toggle(index)"
        >
          <span
            aria-hidden="true"
            class="size-2 shrink-0 rounded-full border"
            :style="{
              backgroundColor: hidden === index ? 'transparent' : item.color,
              borderColor: hidden === index ? 'currentColor' : item.color,
            }"
          ></span>
          {{ item.name }}
        </button>
      </template>
    </div>
    <TimeSeriesChart
      class="min-h-0 flex-1"
      :series="visible"
      :show-legend="false"
      :y-ticks="axis.ticks"
      :value-formatter="valueFormatter"
      :empty-text="t('admin.dashboard.traffic.empty')"
    />
  </div>
</template>
