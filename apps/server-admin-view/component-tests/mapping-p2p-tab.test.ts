import { flushPromises, mount } from "@vue/test-utils";
import { reactive } from "vue";
import { createI18n } from "vue-i18n";
import { createMemoryHistory, createRouter } from "vue-router";
import { describe, expect, it, vi } from "vitest";
import { zhCNAdmin } from "../../../packages/i18n/src/messages/admin/zh-CN";
import MappingManagement from "../src/views/MappingManagement.vue";

const store = reactive({
  config: {
    run_type: 1,
    reverse_proxy_submode: "subdomain",
    protocol_mapping_feature: { enabled: true },
  },
});
vi.mock("../src/store/config", () => ({ useConfigStore: () => store }));

async function setup(runType: number) {
  store.config.run_type = runType;
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [{ path: "/mappings", component: MappingManagement }],
  });
  await router.push("/mappings?tab=p2p&keep=1");
  const wrapper = mount(MappingManagement, {
    global: {
      stubs: {
        SubdomainTab: { template: "<div>Mappings</div>" },
        P2pMonitor: { template: "<div>Monitor</div>" },
      },
      plugins: [
        router,
        createI18n({
          legacy: false,
          locale: "zh-CN",
          messages: { "zh-CN": { admin: zhCNAdmin } },
        }),
      ],
    },
  });
  await flushPromises();
  const tabs = () => wrapper.findAll('[role="tab"]').map((tab) => tab.text());
  return { wrapper, router, tabs };
}

describe("P2P mapping tab", () => {
  it("opens the monitor inline and returns to subdomains when the mode changes", async () => {
    const { wrapper, router, tabs } = await setup(1);
    try {
      expect(tabs()).toEqual(["子域", "P2P"]);
      expect(wrapper.get('[role="tab"][aria-selected="true"]').text()).toBe(
        "P2P",
      );
      expect(wrapper.text()).toContain("Monitor");
      store.config.run_type = 3;
      await flushPromises();
      expect(tabs()).toEqual(["子域", "协议"]);
      expect(wrapper.text()).not.toContain("Monitor");
      expect(router.currentRoute.value.query).toEqual({ keep: "1" });
    } finally {
      wrapper.unmount();
    }
  });
  it("rejects a direct link when only protocol mappings are supported", async () => {
    const { wrapper, router, tabs } = await setup(3);
    try {
      expect(tabs()).toEqual(["子域", "协议"]);
      expect(wrapper.text()).toContain("Mappings");
      expect(wrapper.text()).not.toContain("Monitor");
      expect(router.currentRoute.value.query).toEqual({ keep: "1" });
    } finally {
      wrapper.unmount();
    }
  });
});
