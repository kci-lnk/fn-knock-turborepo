import { flushPromises } from "@vue/test-utils";
import { computed, ref } from "vue";
import { afterEach, expect, it, vi } from "vitest";
import { createReverseProxyMessages } from "@admin-shared/utils/reverseProxyFeedback";
import { ScanAPI, type ScanDiscoverJobStatus } from "../src/lib/api/scan";
import { useSubdomainMappingsView } from "../src/views/subdomain-proxy/useSubdomainMappingsView";
import { useSubdomainDiscoverFlow } from "../src/views/subdomain-proxy/useSubdomainDiscoverFlow";
import { useReverseProxyDiscoverFlow } from "../src/views/reverse-proxy/useReverseProxyDiscoverFlow";
import { createDefaultMapping } from "../src/views/subdomain-proxy/model";
import { buildProxyMapping } from "@admin-shared/utils/proxyMapping";
import type { HostMapping } from "../src/types";

vi.mock("../src/lib/api/client", () => ({ apiClient: {} }));
vi.mock("@admin-shared/utils/toast", () => ({
  toast: { error: vi.fn(), success: vi.fn() },
}));
afterEach(() => {
  vi.restoreAllMocks();
});

const translate = (key: string) => key;
const settings = {
  ensureSaved: async () => ["127.0.0.1/32"],
  loadTargets: async () => {},
};
const run = <T>(fn: () => Promise<T>) => fn();
const mapping = createDefaultMapping();
const hosts = (items: HostMapping[]) => {
  const allMappings = computed(() => items);
  const { existingMappingTargets } = useSubdomainMappingsView({
    allMappings,
    draggableVisibleMappings: ref([]),
    formatHostWithAccessEntryPort: translate,
    groups: computed(() => []),
    isAuthServiceTarget: () => false,
    searchQuery: ref(""),
    trafficRealtimeStats: ref(null),
    translate,
  });
  return { allMappings, existingMappingTargets };
};

it("only active proxy location rules hide a discovered target", () => {
  const location = {
    target: "http://localhost:8080/",
    action: "proxy",
  } as HostMapping["locations"][number];
  const app = {
    ...mapping,
    target: "http://localhost:8888/",
    locations: [location],
  };
  const { existingMappingTargets } = hosts([
    app,
    {
      ...app,
      target_type: "directory",
      locations: [{ ...location, target: "http://localhost:8181" }],
    },
    {
      ...app,
      service_role: "auth",
      locations: [{ ...location, target: "http://localhost:8282" }],
    },
    {
      ...app,
      locations: [
        { ...location, action: "response", target: "http://localhost:8383" },
      ],
    },
  ]);
  expect(existingMappingTargets.value).toEqual(
    new Set(["127.0.0.1:8080", "127.0.0.1:8888"]),
  );
});

it("an aborted poll cannot inject results after dismissal", async () => {
  const controller = new AbortController();
  const onEvent = vi.fn();
  vi.spyOn(ScanAPI, "startDiscoverJob").mockResolvedValue({
    jobId: "old",
  } as ScanDiscoverJobStatus);
  vi.spyOn(ScanAPI, "cancelDiscoverJob").mockResolvedValue(
    {} as ScanDiscoverJobStatus,
  );
  vi.spyOn(ScanAPI, "getDiscoverJob").mockImplementation(async () => {
    controller.abort();
    return {
      services: [{}],
      state: "completed",
      result: {},
    } as ScanDiscoverJobStatus;
  });
  await expect(
    ScanAPI.discoverPolling(
      { target_cidrs: [] },
      { signal: controller.signal, onEvent },
    ),
  ).rejects.toMatchObject({ name: "AbortError" });
  expect(onEvent).not.toHaveBeenCalled();
});

it("keeps distinct endpoints visible but blocks equivalent routes at save time", async () => {
  const scan = vi
    .spyOn(ScanAPI, "discoverPolling")
    .mockImplementation(async (_, options) => {
      const service = {
        host: "127.0.0.1",
        port: 8080,
        serviceKey: "127.0.0.1:8080",
        httpStatus: 200,
        detail: {
          name: "app",
          label: "App",
          isDefault: false,
          rule: buildProxyMapping({ path: "/app", target: "" }),
        },
      };
      const result = {
        host: service.host,
        services: [service],
        foundServices: 1,
        totalPortsScanned: 1,
        configuredConcurrency: 1,
        effectiveConcurrency: 1,
        intensityLevel: "low" as const,
        intensityMode: "auto" as const,
        recommendedLevel: "low" as const,
        scanCidrs: ["127.0.0.1/32"],
        scanHostCount: 1,
        scanScope: null,
        scannedHosts: 1,
      };
      options?.onEvent?.({ type: "done", data: result });
      return result;
    });
  const saveProxyMappings = vi.fn();
  const proxy = useReverseProxyDiscoverFlow({
    allMappings: computed(() => [
      buildProxyMapping({ path: "/app/", target: "http://localhost:9000" }),
    ]),
    currentHostname: "localhost",
    currentPage: ref(1),
    discoverTargetsSettingsRef: ref(settings),
    messages: createReverseProxyMessages(translate),
    runSaveAction: run,
    saveDefaultRoute: vi.fn(),
    saveProxyMappings,
    searchQuery: ref(""),
    translate,
  });
  const saveHostMappings = vi.fn();
  const sub = useSubdomainDiscoverFlow({
    ...hosts([
      {
        ...mapping,
        host: "APP.Example.test.",
        target: "http://localhost:9000",
      },
    ]),
    canManageNewMappings: computed(() => true),
    runSaveMappings: run,
    rootDomainValidationMessage: computed(() => ""),
    savedRootDomain: computed(() => "example.test"),
    saveHostMappings,
    translate,
  });
  sub.setDiscoverDialogRef(settings as unknown as Element);
  proxy.openDiscoverDialog();
  sub.openDiscoverDialog();
  await flushPromises();
  expect(scan).toHaveBeenCalledTimes(2);
  expect(proxy.selectedServices.value).toHaveLength(1);
  expect(sub.selectedServices.value).toHaveLength(1);
  await proxy.saveDiscoveredServices();
  await sub.saveDiscoveredServices();
  expect(saveProxyMappings).not.toHaveBeenCalled();
  expect(saveHostMappings).not.toHaveBeenCalled();
  proxy.selectedServices.value[0]!.detail.rule.path = "app?view=1";
  await proxy.saveDiscoveredServices();
  expect(saveProxyMappings).not.toHaveBeenCalled();
  proxy.selectedServices.value[0]!.detail.rule.path = "/other";
  sub.selectedServices.value[0]!.suggestedSubdomain = "other";
  await proxy.saveDiscoveredServices();
  await sub.saveDiscoveredServices();
  expect(saveProxyMappings).toHaveBeenCalledTimes(1);
  expect(saveHostMappings).toHaveBeenCalledTimes(1);
});
