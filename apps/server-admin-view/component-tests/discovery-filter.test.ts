import { mount } from "@vue/test-utils";
import { expect, it, vi } from "vitest";
import ReverseProxyDiscoverDialog from "../src/views/reverse-proxy/ReverseProxyDiscoverDialog.vue";
import SubdomainDiscoverDialog from "../src/views/subdomain-proxy/SubdomainDiscoverDialog.vue";

vi.mock("vue-i18n", () => ({ useI18n: () => ({ t: (key: string) => key }) }));
vi.mock("@/components/ScanDiscoveryTargetsSettings.vue", () => ({
  default: { template: "<div />" },
}));

const common = {
  open: true,
  onlyHttp200: false,
  discoveredData: null,
  selectedServices: [],
  isAllSelected: false,
  isDiscovering: false,
  isSettingsOpen: false,
  isSelectionValid: false,
  showHostColumn: false,
};
const global = {
  stubs: {
    Dialog: { template: "<div><slot /></div>" },
    DialogContent: { template: "<div><slot /></div>" },
    DialogTitle: true,
    DialogDescription: true,
    RefreshButton: true,
  },
};

it("both dialogs toggle the 200 filter without triggering a rescan", async () => {
  const reverse = mount(ReverseProxyDiscoverDialog, {
    global,
    props: { ...common, isSaving: false, resolveServiceHost: () => "127.0.0.1" },
  });
  const subdomain = mount(SubdomainDiscoverDialog, {
    global,
    props: {
      ...common,
      groupId: null,
      groups: [],
      discoverProgress: null,
      domain: "example.test",
      isSavingMappings: false,
    },
  });
  for (const dialog of [reverse, subdomain]) {
    const input = dialog.get<HTMLInputElement>('label input[type="checkbox"]');
    expect(input.element.checked).toBe(false);
    await input.setValue(true);
    expect(dialog.emitted("update:onlyHttp200")).toEqual([[true]]);
    expect(dialog.emitted("scan")).toBeUndefined();
    dialog.unmount();
  }
});
