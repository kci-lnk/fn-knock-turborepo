import type { TimeSeriesChartSeries } from "@/components/charts/timeSeriesChartModel";

const units = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"] as const;

// Keep four equal intervals. Prefer round steps when they leave 8–15% headroom.
function trafficStep(peak: number) {
  if (peak === 0) return 0.25;
  const target = (peak * 1.08) / 4;
  const magnitude = 10 ** Math.floor(Math.log10(target));
  for (const fraction of [1, 0.5, 0.1, 0.05]) {
    const quantum = magnitude * fraction;
    const step = Math.ceil(target / quantum) * quantum;
    if (step * 4 <= peak * 1.15) return step;
  }
  return target;
}

export function trafficAxis(series: readonly TimeSeriesChartSeries[]) {
  let peak = 0;
  for (const item of series) {
    for (const [, value] of item.data) {
      if (value != null && Number.isFinite(value)) peak = Math.max(peak, value);
    }
  }
  let exponent = 0;
  while (exponent < units.length - 1 && peak >= 1024 ** (exponent + 1)) {
    exponent++;
  }
  const divisor = 1024 ** exponent;
  const step = trafficStep(peak / divisor);
  const ticks = Array.from({ length: 5 }, (_, index) => {
    const amount = Number((index * step).toPrecision(6));
    return { value: amount * divisor, label: String(amount) };
  });
  return { unit: units[exponent], ticks };
}
