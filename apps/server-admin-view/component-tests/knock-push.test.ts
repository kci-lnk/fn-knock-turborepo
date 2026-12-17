import { flushPromises, mount } from "@vue/test-utils";
import { createI18n } from "vue-i18n";
import { afterEach, expect, it, vi } from "vitest";
import { enAdmin } from "../../../packages/i18n/src/messages/admin/en";
import { knockPush } from "../src/lib/api/knock-push";
import KnockPushCard from "../src/views/ssl-settings/KnockPushCard.vue";
import type { SSLCertificateSummary } from "../src/types";

vi.mock("@admin-shared/utils/toast", () => ({
  toast: { error: vi.fn(), success: vi.fn() },
}));

afterEach(() => vi.restoreAllMocks());

function mountCard() {
  return mount(KnockPushCard, {
    props: {
      certificates: ["a", "b"].map(
        (id) =>
          ({ id, label: id, source: "external" }) as SSLCertificateSummary,
      ),
      displayLabel: (cert) => cert.label,
      formatDate: (value) => value,
    },
    global: {
      plugins: [
        createI18n({
          legacy: false,
          locale: "en",
          messages: { en: { admin: enAdmin, common: { cancel: "Cancel" } } },
        }),
      ],
    },
  });
}

it("tests a target without pushing, saves multiple IDs and clears the one-time token", async () => {
  vi.spyOn(knockPush, "list").mockResolvedValue([]);
  const test = vi.spyOn(knockPush, "test").mockResolvedValue();
  const save = vi.spyOn(knockPush, "save").mockResolvedValue();
  const wrapper = mountCard();
  try {
    await flushPromises();
    const click = async (label: string) => {
      const button = wrapper.findAll("button").find((b) => b.text() === label);
      expect(button).toBeDefined();
      await button!.trigger("click");
      await flushPromises();
    };
    await click("Add target");
    const url = "https://example.test/__certificates__/" + "a".repeat(32);
    await wrapper.get("#knock-name").setValue("Remote");
    await wrapper.get("#knock-url").setValue(url);
    await wrapper.get("#knock-token").setValue("example-token");
    await click("Test connection");
    expect(test).toHaveBeenCalledOnce();
    expect(save).not.toHaveBeenCalled();
    expect(
      wrapper.get('button[type="submit"]').attributes("disabled"),
    ).toBeDefined();
    for (const option of wrapper.findAll('input[type="checkbox"]'))
      await option.setValue(true);
    await wrapper.get("form").trigger("submit");
    await flushPromises();
    expect(save).toHaveBeenCalledWith({
      name: "Remote",
      url,
      token: "example-token",
      certificate_ids: ["a", "b"],
    });
    expect(wrapper.find("#knock-token").exists()).toBe(false);
    await click("Add target");
    expect(
      (wrapper.get("#knock-token").element as HTMLInputElement).value,
    ).toBe("");
  } finally {
    wrapper.unmount();
  }
});

it("limits the TLS exception to the chosen LAN address and sends it on test and save", async () => {
  vi.spyOn(knockPush, "list").mockResolvedValue([]);
  const test = vi.spyOn(knockPush, "test").mockResolvedValue();
  const save = vi.spyOn(knockPush, "save").mockResolvedValue();
  const wrapper = mountCard();
  try {
    await flushPromises();
    const click = async (name: string) => {
      await wrapper
        .findAll("button")
        .find((b) => b.text() === name)!
        .trigger("click");
      await flushPromises();
    };
    await click("Add target");
    await wrapper.get("#knock-name").setValue("LAN");
    await wrapper.get("#knock-token").setValue("test-token");
    const url = wrapper.get("#knock-url");
    const address = (host: string) =>
      "https://" + host + ":54321/__certificates__/" + "a".repeat(32);
    for (const host of [
      "auth.example.com",
      "10.0.0.1.example.com",
      "10.010.020.063",
      "10.1",
      "167772161",
      "0x0a000001",
      "10.0.0.1.",
      "172.32.0.1",
      "169.254.169.254",
      "127.0.0.1",
      "8.8.8.8",
    ]) {
      await url.setValue(address(host));
      expect(wrapper.find("#knock-skip-tls").exists()).toBe(false);
    }
    for (const host of ["172.20.0.4", "192.168.0.1", "10.10.20.63"]) {
      await url.setValue(address(host));
      const toggle = wrapper.get<HTMLInputElement>("#knock-skip-tls");
      expect(toggle.element.checked).toBe(false);
      await toggle.setValue(true);
    }
    await click("Test connection");
    expect(test.mock.calls[0]?.[0].skip_tls_verify).toBe(true);
    await url.setValue(address("auth.example.com"));
    expect(wrapper.find("#knock-skip-tls").exists()).toBe(false);
    await click("Test connection");
    expect(test.mock.calls[1]?.[0].skip_tls_verify).toBeFalsy();
    await url.setValue(address("10.10.20.63"));
    await wrapper.get("#knock-skip-tls").setValue(true);
    await wrapper.get('fieldset input[type="checkbox"]').setValue(true);
    await wrapper.get("form").trigger("submit");
    await flushPromises();
    expect(save.mock.calls[0]?.[0]).toMatchObject({
      skip_tls_verify: true,
      certificate_ids: ["a"],
    });
  } finally {
    wrapper.unmount();
  }
});

it("shows the saved exception and lets the user restore verification without retyping the token", async () => {
  const url = "https://10.10.20.63:54321/__certificates__/" + "b".repeat(32);
  vi.spyOn(knockPush, "list").mockResolvedValue([
    {
      id: "receiver",
      name: "LAN",
      url,
      instance: "b",
      skip_tls_verify: true,
      subscriptions: [
        {
          source_id: "a",
          stream: "one",
          result: "stored",
          updated_at: "",
          attempts: 0,
          retry_at: 0,
          version: "v1",
        },
      ],
    },
  ]);
  const save = vi.spyOn(knockPush, "save").mockResolvedValue();
  const wrapper = mountCard();
  try {
    await flushPromises();
    const settings = () =>
      wrapper.findAll("button").find((button) => button.text() === "Settings")!;
    await settings().trigger("click");
    await flushPromises();
    expect(wrapper.text()).toContain(enAdmin.certConfig.knock.tlsSkipped);
    await settings().trigger("click");
    await flushPromises();
    const toggle = wrapper.get<HTMLInputElement>("#knock-skip-tls");
    expect(toggle.element.checked).toBe(true);
    await toggle.setValue(false);
    await wrapper.get("form").trigger("submit");
    await flushPromises();
    expect(save.mock.calls[0]?.[0]).toMatchObject({
      id: "receiver",
      url,
      skip_tls_verify: false,
      token: undefined,
      certificate_ids: ["a"],
    });
  } finally {
    wrapper.unmount();
  }
});
