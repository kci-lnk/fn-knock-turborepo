import { flushPromises, mount } from "@vue/test-utils";
import { createI18n } from "vue-i18n";
import { beforeEach, expect, it, vi } from "vitest";
import EventRequests from "../src/views/event-center/EventRequests.vue";
import type { SystemEventRecord } from "../src/types";
import { enAdmin } from "../../../packages/i18n/src/messages/admin/en";

const getEntries = vi.hoisted(() => vi.fn());
vi.mock("@/lib/api/gateway", () => ({ GatewayLogsAPI: { getEntries } }));
const id = "trc_3f93d40a-89ea-4dbe-a04f-67692778d973";
const event: SystemEventRecord = {
  id: "event",
  type: "FN_EVENT_SECURITY_SCANNER_BLOCKED",
  level: "WARN",
  source: "SERVER_ADMIN",
  happened_at: "2026-12-13T00:02:00Z",
  payload: {
    ip: "192.0.2.1",
    trace_id: id,
    request_summary: { path: "/last", method: "GET" },
    hits: [{ path: "/first" }, { path: "/last", trace_id: id }],
  },
};
const setup = (input = event) =>
  mount(EventRequests, {
    props: { event: input },
    global: {
      stubs: { TraceIdLink: true, DetailFieldsGrid: true },
      plugins: [
        createI18n({
          legacy: false,
          locale: "en",
          missingWarn: false,
          messages: { en: { admin: enAdmin } },
        }),
      ],
    },
  });
beforeEach(() => getEntries.mockReset().mockResolvedValue({ items: [] }));
it("loads only one context page and fetches exact details on demand", async () => {
  const w = setup();
  await flushPromises();
  expect(getEntries).toHaveBeenCalledTimes(1);
  expect(getEntries).toHaveBeenCalledWith(
    expect.objectContaining({
      client_ip: "192.0.2.1",
      start_at: "2026-12-12T23:57:00.000Z",
      end_at: "2026-12-13T00:07:00.000Z",
    }),
  );
  await w.get("select").setValue("15");
  await flushPromises();
  expect(getEntries).toHaveBeenLastCalledWith(
    expect.objectContaining({ end_at: "2026-12-13T00:17:00.000Z" }),
  );
  expect(w.text()).toContain("/first");
  await w.get("button").trigger("click");
  await flushPromises();
  expect(getEntries).toHaveBeenLastCalledWith({ trace_id: id });
  expect(w.text()).toContain("Request log not found");
  expect(w.text()).toContain("/last");
  getEntries.mockResolvedValueOnce({
    items: [{ trace_id: id, method: "GET", path: "/last", status: 403 }],
  });
  await w.get("button").trigger("click");
  await flushPromises();
  expect(w.text()).toContain("Back to list");
  await w.get("button").trigger("click");
  expect(w.get("select").element.value).toBe("15");
  w.unmount();
});
it("does not query arbitrary logs for an old event without a source", async () => {
  const w = setup({ ...event, payload: {} });
  await flushPromises();
  expect(getEntries).not.toHaveBeenCalled();
  expect(w.text()).toContain("No request ID");
  w.unmount();
});
it("ignores a delayed page from the previous time window", async () => {
  let finish!: (page: unknown) => void;
  getEntries.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)));
  const w = setup();
  await w.get("select").setValue("1");
  await flushPromises();
  finish({ items: [{ path: "/stale" }] });
  await flushPromises();
  expect(w.text()).not.toContain("/stale");
  w.unmount();
});

it("marks the legacy WAF trace even if the primary request ID differs", async () => {
  const waf = id.replace("trc_", "waf_");
  getEntries.mockResolvedValueOnce({
    items: [
      {
        trace_id: id,
        waf_trace_id: waf,
        path: "/old",
        status: 403,
        time: event.happened_at,
      },
    ],
  });
  const w = setup({
    ...event,
    type: "FN_EVENT_WAF_BLOCKED",
    payload: { ip: "192.0.2.1", waf_trace_id: waf },
  });
  await flushPromises();
  expect(w.findAll("section").at(-1)?.text()).toContain("Triggering request");
  w.unmount();
});

it("isolates failed lookups and clears pending requests on event change", async () => {
  const w = setup();
  await flushPromises();
  await w.get("button").trigger("click");
  await flushPromises();
  expect(w.findAll('[role="status"]')).toHaveLength(1);
  let finish!: (value: unknown) => void;
  getEntries.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)));
  await w.get("button").trigger("click");
  await w.setProps({
    event: { ...event, id: "other", payload: { ip: "not-an-ip" } },
  });
  finish({ items: [{ trace_id: id, path: "/old" }] });
  await flushPromises();
  expect(w.text()).not.toContain("Back to list");
  expect(w.text()).toContain("No source IP");
  expect(getEntries).toHaveBeenCalledTimes(3);
  w.unmount();
});
