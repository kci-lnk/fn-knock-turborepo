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

it("tests a target without pushing, saves multiple IDs and clears the one-time token", async () => {
  vi.spyOn(knockPush, "list").mockResolvedValue([]);
  const test = vi.spyOn(knockPush, "test").mockResolvedValue();
  const save = vi.spyOn(knockPush, "save").mockResolvedValue();
  const wrapper = mount(KnockPushCard, {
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
