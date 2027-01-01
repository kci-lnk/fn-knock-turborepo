import { mount, flushPromises } from "@vue/test-utils";
import { createI18n } from "vue-i18n";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { nextTick, h, ref, defineComponent } from "vue";
import P2pActivityButton from "../src/views/subdomain-proxy/P2pActivityButton.vue";
import { provideP2pActivity } from "../src/views/subdomain-proxy/useP2pActivity";
import { createDefaultMapping } from "../src/views/subdomain-proxy/model";
import { zhCNCommon } from "../../../packages/i18n/src/messages/common/zh-CN";
import { zhCNAdmin } from "../../../packages/i18n/src/messages/admin/zh-CN";
import { enAdmin } from "../../../packages/i18n/src/messages/admin/en";
import P2pApplicationDialog from "../src/views/subdomain-proxy/P2pApplicationDialog.vue";
import P2pMonitor from "../src/views/subdomain-proxy/P2pMonitor.vue";
import { gatewayP2pApi } from "../src/lib/api/gateway-p2p";

vi.mock("../src/lib/api/gateway-p2p", () => ({
  gatewayP2pApi: { get: vi.fn(), activity: vi.fn(), set: vi.fn() },
}));
const save = vi.mocked(gatewayP2pApi.set);
const get = vi.mocked(gatewayP2pApi.get);
const activity = vi.mocked(gatewayP2pApi.activity);
const row = {
  connection_no: 9,
  user: "Alex",
  host: "media.example",
  state: "direct",
  reason: "switch",
  direct_bytes: 67108864,
  direct_bytes_per_second: 2097152,
  rtt_us: 25000,
  changed_at_ms: 10000,
};
const response = {
  mode: "builtin",
  urls: [],
  stats: {
    peers: 1,
    ready_peers: 1,
    direct_streams: 1,
    takeover_streams: 0,
    takeovers: 0,
    direct_bytes: 67108864,
    takeover_bytes: 0,
    applications: [
      {
        host: row.host,
        direct_users: 1,
        direct_bytes_per_second: row.direct_bytes_per_second,
      },
    ],
    connections: [row],
  },
};
function visibility(state: string) {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    value: state,
  });
  document.dispatchEvent(new Event("visibilitychange"));
}
function render(locale = "en") {
  return mount(P2pMonitor, {
    attachTo: document.body,
    global: {
      plugins: [
        createI18n({
          legacy: false,
          locale,
          messages: {
            en: { admin: enAdmin },
            "zh-CN": { admin: zhCNAdmin, common: zhCNCommon },
          },
        }),
      ],
    },
  });
}
beforeEach(() => {
  vi.useFakeTimers();
  visibility("visible");
  get.mockReset();
  save.mockReset();
  activity.mockReset();
});
afterEach(() => {
  vi.useRealTimers();
  Reflect.deleteProperty(document, "visibilityState");
  document.body.innerHTML = "";
});
describe("live P2P connections", () => {
  it("refreshes only while visible and clears stale rows on outage", async () => {
    get.mockResolvedValue(response);
    const w = render();
    try {
      await flushPromises();
      const body = () => document.body.textContent ?? "";
      for (const label of [
        "Alex",
        "media.example",
        "2.0 MiB/s",
        "64.0 MiB",
        "25 ms",
        "P2P direct",
      ])
        expect(body()).toContain(label);
      expect(get).toHaveBeenCalledTimes(1);
      get.mockResolvedValueOnce({
        ...response,
        stats: {
          ...response.stats,
          connections: [{ ...row, state: "https", reason: "slow" }],
        },
      });
      await vi.advanceTimersByTimeAsync(2000);
      expect(body()).toContain("P2P slowed");
      expect(body()).not.toContain("2.0 MiB/s");
      expect(body()).toContain("0 B/s");
      expect(body()).toContain("64.0 MiB");
      visibility("hidden");
      await nextTick();
      await vi.advanceTimersByTimeAsync(8000);
      expect(get).toHaveBeenCalledTimes(2);
      get.mockRejectedValueOnce(new Error("offline"));
      visibility("visible");
      await flushPromises();
      expect(body()).toContain("Gateway unavailable");
      expect(body()).not.toContain("Alex");
      await vi.advanceTimersByTimeAsync(5000);
      expect(body()).toContain("Alex");
      w.unmount();
      await vi.advanceTimersByTimeAsync(5000);
      expect(get).toHaveBeenCalledTimes(4);
    } finally {
      if (w.exists()) w.unmount();
    }
  });
  it("keeps Chinese metrics compact and distinguishes duplicate connections", async () => {
    get.mockResolvedValueOnce(response).mockResolvedValueOnce({
      ...response,
      stats: {
        ...response.stats,
        connections: [row, { ...row, connection_no: 10 }],
      },
    });
    const w = render("zh-CN");
    try {
      await flushPromises();
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      const panel = w.element.parentElement!;
      expect(panel.querySelector("details")?.open).toBe(false);
      for (const text of [
        "P2P 监控",
        "2 MB/s",
        "64 MB",
        "预计直连更快",
        "统计详情",
      ])
        expect(panel.textContent).toContain(text);
      expect(panel.textContent).not.toContain("#9");
      await vi.advanceTimersByTimeAsync(2000);
      expect(panel.textContent).toContain("#9");
      expect(panel.textContent).toContain("#10");
    } finally {
      w.unmount();
    }
  });
  it("does not overlap slow polls and aborts on unmount", async () => {
    get.mockReturnValueOnce(new Promise(() => {}));
    const w = render();
    await vi.advanceTimersByTimeAsync(10000);
    expect(get).toHaveBeenCalledTimes(1);
    const signal = get.mock.calls[0]?.[0];
    w.unmount();
    expect(signal?.aborted).toBe(true);
  });
});

describe("global STUN settings", () => {
  const button = (name: string) =>
    [...document.querySelectorAll("button")].find(
      (b) => b.textContent?.trim() === name,
    )!;
  const radio = (mode: string) =>
    document.querySelector<HTMLInputElement>(
      `input[name="stun-mode"][value="${mode}"]`,
    )!;
  it("keeps unsaved edits through polling and only sends custom addresses on save", async () => {
    get.mockResolvedValue(response);
    const w = render("zh-CN");
    try {
      await flushPromises();
      button("全局 STUN 设置").click();
      await flushPromises();
      expect(get).toHaveBeenCalledTimes(1);
      expect(radio("builtin").checked).toBe(true);
      radio("custom").click();
      await flushPromises();
      expect(button("保存").disabled).toBe(true);
      const input = document.querySelector("textarea")!;
      for (const bad of [
        "stun:bad..example",
        "stun:host:0",
        "stun:host:65536",
        "stun://host",
        "turn:host",
        "stun:host/path",
      ]) {
        input.value = "stun:host\n\n" + bad;
        input.dispatchEvent(new Event("input"));
        await flushPromises();
        expect(button("保存").disabled).toBe(true);
        expect(document.getElementById("stun-help")?.textContent).toContain(
          "第 3 行",
        );
      }
      const urls = ["stun:one.example:3478", "stun:[2001:db8::1]:3478"];
      input.value = "  " + urls.join("\n\n") + " ";
      input.dispatchEvent(new Event("input"));
      get.mockResolvedValueOnce({ ...response, mode: "off" });
      await vi.advanceTimersByTimeAsync(2000);
      expect(radio("custom").checked).toBe(true);
      expect(input.value.trim()).toContain(urls[1]);
      save.mockRejectedValueOnce(new Error("network"));
      button("保存").click();
      await flushPromises();
      expect(save).toHaveBeenCalledWith({ mode: "custom", urls });
      expect(document.querySelector('[role="alert"]')?.textContent).toContain(
        "STUN",
      );
      expect(input.value.trim()).toContain(urls[1]);
      save.mockResolvedValueOnce({ ...response, mode: "custom", urls });
      button("保存").click();
      await flushPromises();
      expect(document.querySelector('[role="dialog"]')).toBeNull();
      button("全局 STUN 设置").click();
      await flushPromises();
      expect(radio("custom").checked).toBe(true);
      expect(document.querySelector("textarea")?.value).toBe(urls.join("\n"));
      expect(button("保存").disabled).toBe(true);
    } finally {
      w.unmount();
    }
  });

  it("retries a failed load and allows disabling STUN without gateway stats", async () => {
    get
      .mockRejectedValueOnce(new Error("network"))
      .mockResolvedValue({ ...response, stats: null });
    const w = render("zh-CN");
    try {
      await flushPromises();
      button("全局 STUN 设置").click();
      await flushPromises();
      button("重试").click();
      await flushPromises();
      expect(get).toHaveBeenCalledTimes(2);
      radio("off").click();
      await nextTick();
      save.mockResolvedValueOnce({ ...response, mode: "off" });
      button("保存").click();
      await flushPromises();
      expect(save).toHaveBeenCalledWith({ mode: "off", urls: [] });
      await vi.advanceTimersByTimeAsync(2000);
      expect(get).toHaveBeenCalledTimes(2);
    } finally {
      w.unmount();
    }
  });
});

describe("per-application P2P status", () => {
  function list() {
    const mappings = ref(
      [
        "MEDIA.example:8443",
        "drive.example",
        "off.example",
        "disabled.example",
        "public.example",
      ].map((host, i) => ({
        ...createDefaultMapping(),
        host,
        target: "https://upstream.example",
        p2p_enabled: i !== 2,
        disabled: i === 3,
        use_auth: i !== 4,
        title: "App " + i,
      })),
    );
    const wrapper = mount(
      defineComponent({
        setup() {
          provideP2pActivity(() => mappings.value);
          return () =>
            h("section", [
              h(P2pApplicationDialog),
              ...mappings.value.map((m) =>
                h(P2pActivityButton, { mapping: m, key: m.host }),
              ),
            ]);
        },
      }),
      {
        attachTo: document.body,
        global: {
          plugins: [
            createI18n({
              legacy: false,
              locale: "zh-CN",
              messages: { "zh-CN": { admin: zhCNAdmin, common: zhCNCommon } },
            }),
          ],
        },
      },
    );
    return { wrapper, mappings };
  }
  it("shares one list poll, isolates host details and resumes after close", async () => {
    activity.mockResolvedValue(response.stats.applications);
    get.mockResolvedValue({
      ...response,
      stats: {
        ...response.stats,
        connections: [
          row,
          {
            ...row,
            connection_no: 10,
            host: "drive.example",
            user: "Unrelated",
          },
        ],
      },
    });
    const { wrapper } = list();
    try {
      await flushPromises();
      expect(get).not.toHaveBeenCalled();
      expect(activity).toHaveBeenCalledTimes(1);
      const buttons = wrapper
        .findAll("button")
        .filter((b) => b.text().startsWith("P2P "));
      const active = buttons.find((b) => b.text().includes("1 人"));
      expect(active?.text()).toContain("2 MB/s");
      expect(buttons).toHaveLength(1);
      await active!.trigger("click");
      await flushPromises();
      const dialog = document.querySelector('[role="dialog"]')!;
      expect(dialog.textContent).not.toContain("STUN");
      expect(dialog.textContent).toContain("App 0");
      expect(dialog.textContent).toContain("Alex");
      expect(dialog.textContent).not.toContain("Unrelated");
      expect(dialog.querySelector("details")).toBeNull();
      get.mockResolvedValueOnce({
        ...response,
        stats: { ...response.stats, applications: [], connections: [] },
      });
      activity.mockResolvedValue([]);
      await vi.advanceTimersByTimeAsync(2000);
      expect(
        wrapper.findComponent(P2pActivityButton).find("button").exists(),
      ).toBe(false);
      expect(dialog.textContent).toContain("暂无连接");
      expect(activity).toHaveBeenCalledTimes(1);
      expect(get).toHaveBeenCalledTimes(2);
      dialog
        .querySelector<HTMLButtonElement>('[data-slot="dialog-close"]')!
        .click();
      await flushPromises();
      expect(activity).toHaveBeenCalledTimes(2);
    } finally {
      wrapper.unmount();
    }
  });
  it("removes the indicator after the last user leaves and restores it on reconnect", async () => {
    const [app] = response.stats.applications;
    activity
      .mockResolvedValueOnce(response.stats.applications)
      .mockResolvedValueOnce([{ ...app!, direct_users: 0 }])
      .mockResolvedValueOnce([{ ...app!, direct_bytes_per_second: 0 }])
      .mockResolvedValueOnce([])
      .mockResolvedValueOnce(response.stats.applications)
      .mockRejectedValueOnce(new Error("offline"));
    const { wrapper } = list();
    const indicators = () =>
      wrapper
        .findAllComponents(P2pActivityButton)
        .filter((b) => b.find("button").exists());
    try {
      expect(indicators()).toHaveLength(0);
      await flushPromises();
      expect(indicators()).toHaveLength(1);
      for (const count of [0, 1, 0, 1, 0]) {
        await vi.advanceTimersByTimeAsync(2000);
        expect(indicators()).toHaveLength(count);
      }
    } finally {
      wrapper.unmount();
    }
  });
  it("hides missing and idle telemetry and stops without visible eligible mappings", async () => {
    activity.mockRejectedValueOnce(new Error("offline")).mockResolvedValue([]);
    const { wrapper, mappings } = list();
    try {
      await flushPromises();
      expect(wrapper.text()).not.toContain("P2P —");
      expect(wrapper.text()).not.toContain("0 人");
      await vi.advanceTimersByTimeAsync(5000);
      expect(wrapper.text()).not.toContain("0 人");
      visibility("hidden");
      await nextTick();
      await vi.advanceTimersByTimeAsync(8000);
      expect(activity).toHaveBeenCalledTimes(2);
      visibility("visible");
      await flushPromises();
      expect(activity).toHaveBeenCalledTimes(3);
      mappings.value = [];
      await nextTick();
      await vi.advanceTimersByTimeAsync(6000);
      expect(activity).toHaveBeenCalledTimes(3);
      expect(activity.mock.calls.at(-1)?.[0].aborted).toBe(true);
    } finally {
      wrapper.unmount();
    }
  });
});
