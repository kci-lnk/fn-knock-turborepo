import { flushPromises, mount } from "@vue/test-utils";
import { ref } from "vue";
import { useDDNSStatus } from "../src/views/ddns-management/useDDNSStatus";
import { createI18n } from "vue-i18n";
import { afterEach, expect, it, vi } from "vitest";
import { enAdmin } from "../../../packages/i18n/src/messages/admin/en";
import { enCommon } from "../../../packages/i18n/src/messages/common/en";
import {
  DDNSAPI,
  type DDNSStatusPayload,
  type DDNSSettingsPayload,
} from "../src/lib/api/ddns";
import FnosIpv6Recovery from "../src/views/system-settings/FnosIpv6Recovery.vue";

vi.mock("@admin-shared/utils/toast", () => ({
  toast: { error: vi.fn(), success: vi.fn() },
}));
afterEach(() => vi.restoreAllMocks());

function setup(detected = "ens33") {
  const ipv6Recovery = {
    enabled: false,
    phase: "idle",
    detected,
    interfaceName: "",
    interfaces: ["ens33", "ens34"],
  };
  vi.spyOn(DDNSAPI, "getStatus").mockResolvedValue({
    ipv6Recovery,
  } as DDNSStatusPayload);
  const save = vi
    .spyOn(DDNSAPI, "saveSettings")
    .mockResolvedValue({} as DDNSSettingsPayload);
  const page = mount(FnosIpv6Recovery, {
    global: {
      plugins: [
        createI18n({
          legacy: false,
          locale: "en",
          messages: { en: { admin: enAdmin, common: enCommon } },
        }),
      ],
    },
  });
  return { page, save };
}
it("keeps an unsaved switch separate from running status and persists only the recovery setting", async () => {
  const { page, save } = setup();
  try {
    await flushPromises();
    expect(page.find("#ddns-recovery-device").exists()).toBe(false);
    await page.get("#ddns-recovery").trigger("click");
    await flushPromises();
    expect(page.text()).toContain("Unsaved changes");
    expect(page.text()).toContain("SSH");
    expect(save).not.toHaveBeenCalled();
    await page.get('button[aria-label="Refresh"]').trigger("click");
    await flushPromises();
    expect(page.text()).toContain("Unsaved changes");
    const button = page
      .findAll("button")
      .find((el) => el.text() === "Save and enable");
    await button!.trigger("click");
    await flushPromises();
    expect(save).toHaveBeenCalledWith({
      ipv6Recovery: { enabled: true, interfaceName: "ens33" },
    });
    expect(page.text()).not.toContain("Unsaved changes");
    expect(page.text()).toContain("Waiting for check");
  } finally {
    page.unmount();
  }
});
it("requires a device selection when automatic detection is ambiguous", async () => {
  const { page, save } = setup("");
  try {
    await flushPromises();
    await page.get("#ddns-recovery").trigger("click");
    await flushPromises();
    expect(
      page
        .findAll("button")
        .find((b) => b.text() === "Save and enable")!
        .attributes("disabled"),
    ).toBeDefined();
    await page
      .findAll("button")
      .find((b) => b.text() === "Cancel")!
      .trigger("click");
    expect(page.find("#ddns-recovery-device").exists()).toBe(false);
    expect(save).not.toHaveBeenCalled();
  } finally {
    page.unmount();
  }
});

it("only suggests recovery with an active DDNS service and a selectable device", () => {
  const { applyStatus, getRecoveryAlert } = useDDNSStatus({
    selectedProvider: ref(""),
  });
  const ago = (minutes: number) =>
    new Date(Date.now() - minutes * 60_000).toISOString();
  const logs = [0, 10, 20].map((minutes) => ({
    targetId: "primary",
    time: ago(minutes),
    message: "lookup failed",
    level: "warn" as const,
    networkSignal: "ipv6" as const,
  }));
  const status = {
    enabled: true,
    updateIntervalMinutes: 10,
    targets: [
      {
        id: "primary",
        enabled: true,
        isPrimary: true,
        updatedAt: ago(60),
        updateScope: "dual_stack",
        lastCheck: { checked_at: ago(0) },
      },
    ],
    ipv6Recovery: { enabled: false, interfaces: ["ens33"] },
  } as DDNSStatusPayload;
  applyStatus(status);
  expect(getRecoveryAlert(logs, true)).toBe("ipv6");
  expect(getRecoveryAlert(logs, false)).toBeUndefined();
  applyStatus({ ...status, enabled: false });
  expect(getRecoveryAlert(logs, true)).toBeUndefined();
  applyStatus({
    ...status,
    ipv6Recovery: { ...status.ipv6Recovery!, interfaces: [] },
  });
  expect(getRecoveryAlert(logs, true)).toBeUndefined();
  applyStatus({
    ...status,
    ipv6Recovery: { ...status.ipv6Recovery!, enabled: true },
  });
  expect(getRecoveryAlert(logs, true)).toBeUndefined();
});

it("can disable the saved setting when NetworkManager is unavailable", async () => {
  const { page, save } = setup();
  try {
    await flushPromises();
    vi.mocked(DDNSAPI.getStatus).mockResolvedValue({
      ipv6Recovery: {
        enabled: true,
        phase: "blocked",
        discoveryError: "networkManager",
        interfaceName: "ens33",
        detected: "",
        interfaces: [],
      },
    } as DDNSStatusPayload);
    await page.get('button[aria-label="Refresh"]').trigger("click");
    await flushPromises();
    expect(page.get('[role="alert"]').text()).toContain("nmcli");
    expect(page.text()).not.toContain("No eligible interface");
    await page.get("#ddns-recovery").trigger("click");
    await flushPromises();
    await page
      .findAll("button")
      .find((b) => b.text() === "Save and disable")!
      .trigger("click");
    await flushPromises();
    expect(save).toHaveBeenCalledWith({
      ipv6Recovery: { enabled: false, interfaceName: "ens33" },
    });
    expect(page.get("#ddns-recovery").attributes("disabled")).toBeDefined();
  } finally {
    page.unmount();
  }
});

it("rescans on entry and refresh, but only reads cached status on the timer", async () => {
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  const { page, save } = setup();
  try {
    await flushPromises();
    const status = vi.mocked(DDNSAPI.getStatus);
    expect(status).toHaveBeenCalledWith({ refreshRecoveryInterfaces: true });
    status.mockResolvedValueOnce({
      ipv6Recovery: {
        enabled: false,
        phase: "idle",
        interfaceName: "",
        detected: "",
        interfaces: [],
        excludedInterfaces: { eth0: "member", eth1: "manual", eth2: "manual" },
      },
    } as DDNSStatusPayload);
    await vi.advanceTimersByTimeAsync(15000);
    await flushPromises();
    expect(status).toHaveBeenLastCalledWith(undefined);
    expect(page.get("#ddns-recovery").attributes("disabled")).toBeDefined();
    const alert = page.get('[role="alert"]').text();
    expect(alert).toContain("eth0");
    expect(alert).toContain("Member of a bridge");
    expect(alert).toContain("eth1, eth2");
    expect(alert).toContain("Manual IPv6 configuration");

    await page.get('button[aria-label="Refresh"]').trigger("click");
    await flushPromises();
    expect(status).toHaveBeenLastCalledWith({
      refreshRecoveryInterfaces: true,
    });
    expect(page.get("#ddns-recovery").attributes("disabled")).toBeUndefined();
    expect(page.find('[role="alert"]').exists()).toBe(false);
    expect(save).not.toHaveBeenCalled();
  } finally {
    page.unmount();
    vi.useRealTimers();
  }
});
