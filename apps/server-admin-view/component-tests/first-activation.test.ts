import { flushPromises, mount } from "@vue/test-utils";
import { ref } from "vue";
import { createI18n } from "vue-i18n";
import { afterEach, describe, expect, it, vi } from "vitest";
import { enAdmin } from "../../../packages/i18n/src/messages/admin/en";
import { SystemAPI } from "../src/lib/api/system";
import { DDNSAPI } from "../src/lib/api/ddns";
import type { SSLStatus } from "../src/types";
import { useDDNSPrimaryConfigActions } from "../src/views/ddns-management/useDDNSPrimaryConfigActions";
import { activationChoice } from "../src/views/ssl-settings/certificateActivation";
import CertificateActivationResult from "../src/views/ssl-settings/CertificateActivationResult.vue";

vi.mock("@admin-shared/utils/toast", () => ({
  toast: { success: vi.fn(), error: vi.fn() },
}));
afterEach(() => vi.restoreAllMocks());

describe("first setup", () => {
  it("only requests activation for an explicit save and enable", async () => {
    const save = vi.spyOn(DDNSAPI, "saveConfig").mockResolvedValue();
    const select = vi.spyOn(DDNSAPI, "setProvider").mockResolvedValue();
    const config = { domain: "home.example.test" };
    const actions = useDDNSPrimaryConfigActions({
      loadConfig: vi.fn(),
      loadStatus: vi.fn(),
      normalizeForSubmit: vi.fn(),
      refreshPolling: vi.fn(),
      resetFieldEditReady: vi.fn(),
      validate: () => true,
      providerConfig: ref(config),
      savedProvider: ref(""),
      savedProviderConfig: ref({}),
      selectedProvider: ref("cloudflare"),
      translate: (key) => key,
    });
    await actions.onSaveConfig(true);
    expect(save).toHaveBeenLastCalledWith("cloudflare", config, true);
    expect(select).not.toHaveBeenCalled();
    await actions.onSaveConfig(false);
    await actions.onSaveConfigSilent();
    expect(save.mock.calls.map((call) => call[2])).toEqual([
      true,
      false,
      false,
    ]);
  });

  it("defaults to activation only for a new certificate in an empty library", () => {
    const empty = { certificates: [] } as unknown as SSLStatus;
    expect(activationChoice(empty, true)).toEqual({
      expectedId: "",
      primary: true,
    });
    expect(activationChoice(empty, false).primary).toBe(false);
    expect(activationChoice(null, true)).toEqual({
      expectedId: undefined,
      primary: false,
    });
    const stored = { certificates: [{ id: "b" }] } as SSLStatus;
    expect(activationChoice(stored, true).primary).toBe(false);
    expect(activationChoice({ ...stored, activeCertId: "b" }, true)).toEqual({
      expectedId: "b",
      primary: false,
    });
  });

  it("keeps a failed redirect retryable even for an HTTP 200 response", async () => {
    const details = (active: boolean) =>
      ({
        enabled: active,
        runtime: {
          active,
          status: active ? "active" : "error",
          last_error: active ? null : "Port busy",
        },
      }) as Awaited<ReturnType<typeof SystemAPI.getAutoHttpsDetails>>;
    vi.spyOn(SystemAPI, "getAutoHttpsDetails").mockResolvedValue(
      details(false),
    );
    const retry = vi
      .spyOn(SystemAPI, "updateAutoHttps")
      .mockResolvedValueOnce(details(false))
      .mockResolvedValueOnce(details(true));
    const wrapper = mount(CertificateActivationResult, {
      props: { result: "redirect_failed" },
      global: {
        plugins: [
          createI18n({
            legacy: false,
            locale: "en",
            messages: { en: { admin: enAdmin } },
          }),
        ],
      },
    });
    await flushPromises();
    expect(wrapper.text()).toContain("Port busy");
    await wrapper.get("button").trigger("click");
    await flushPromises();
    expect(retry).toHaveBeenCalledWith({ enabled: true });
    expect(wrapper.text()).toContain("Port busy");
    await wrapper.get("button").trigger("click");
    await flushPromises();
    expect(wrapper.find("button").exists()).toBe(false);
    expect(wrapper.text()).toContain("redirects are active");
    wrapper.unmount();
  });
});
