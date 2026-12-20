import { flushPromises, mount } from "@vue/test-utils";
import { createI18n } from "vue-i18n";
import { describe, expect, it, vi } from "vitest";
import type uPlot from "uplot";
import DashboardTrafficChart from "../src/views/dashboard/DashboardTrafficChart.vue";
import { trafficAxis } from "../src/views/dashboard/trafficAxis";

const plots = vi.hoisted(() => vi.fn());
vi.mock("uplot", () => ({
  default: class {
    constructor(options: uPlot.Options, data: uPlot.AlignedData) {
      plots(options, data);
    }
    destroy() {}
    setSize() {}
  },
}));

function series(inbound: number[], outbound: number[]) {
  return [inbound, outbound].map((values, index) => ({
    name: index === 0 ? "Ingress" : "Egress",
    color: index === 0 ? "#0f766e" : "#c2410c",
    data: values.map((value, i) => [1700000000 + i * 60, value] as const),
  }));
}

describe("dashboard traffic axis", () => {
  it("keeps four readable intervals and a small margin over the visible peak", () => {
    for (const peak of [
      0.001,
      0.25,
      1,
      4.1,
      360,
      910,
      1024,
      3686,
      4.5 * 1024 ** 2,
      1e10,
    ]) {
      const { ticks } = trafficAxis(series([peak, peak], [0]));
      expect(ticks[0]?.value).toBe(0);
      expect(new Set(ticks.map((tick) => tick.label)).size).toBe(5);
      const top = ticks[4]!.value;
      expect(top / peak).toBeGreaterThanOrEqual(1.07999);
      expect(top / peak).toBeLessThanOrEqual(1.15001);
    }
    expect(trafficAxis(series([0], [0])).ticks[4]?.value).toBe(1);
  });

  it("rescales the visible data, keeps the selection on refresh, and separates zero from empty", async () => {
    const wrapper = mount(DashboardTrafficChart, {
      props: { series: series([360, 10], [3686, 30]), valueFormatter: String },
      global: {
        plugins: [
          createI18n({
            legacy: false,
            locale: "en",
            messages: {
              en: {
                admin: { dashboard: { traffic: { empty: "No samples" } } },
              },
            },
          }),
        ],
      },
    });
    const lastPlot = () => plots.mock.calls.at(-1)![0];
    const axisLabels = () => lastPlot().axes[1].values();
    const [incoming, outgoing] = wrapper.findAll("button");
    await flushPromises();
    expect(wrapper.text()).toContain("KB/s");
    expect(axisLabels()).toEqual(["0", "1", "2", "3", "4"]);
    expect(lastPlot().scales.y.range()).toEqual([0, 4096]);
    await outgoing!.trigger("click");
    await flushPromises();
    expect(outgoing!.attributes("aria-pressed")).toBe("false");
    expect(wrapper.text()).not.toContain("KB/s");
    expect(axisLabels()).toEqual(["0", "100", "200", "300", "400"]);
    expect(plots.mock.calls.at(-1)![1].slice(1)).toEqual([[360, 10]]);
    await wrapper.setProps({ series: series([0, 0], [910]) });
    await flushPromises();
    expect(lastPlot().scales.y.range()).toEqual([0, 1]);
    expect(wrapper.text()).not.toContain("No samples");
    await incoming!.trigger("click");
    await flushPromises();
    expect(outgoing!.attributes("aria-pressed")).toBe("true");
    expect(lastPlot().series[1].points.show).toBe(true);
    expect(lastPlot().scales.y.range()).toEqual([0, 1000]);
    await incoming!.trigger("click");
    await flushPromises();
    expect(lastPlot().series).toHaveLength(3);
    await wrapper.setProps({ series: series([], []) });
    await flushPromises();
    expect(wrapper.text()).toContain("No samples");
    wrapper.unmount();
  });
});
