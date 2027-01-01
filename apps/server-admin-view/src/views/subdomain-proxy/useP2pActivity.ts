import {
  computed,
  inject,
  onActivated,
  onDeactivated,
  provide,
  ref,
  shallowRef,
  watch,
  type InjectionKey,
} from "vue";
import { useDocumentVisibility } from "@vueuse/core";
import {
  gatewayP2pApi,
  type GatewayP2pApplication,
} from "@/lib/api/gateway-p2p";
import { isP2pMapping } from "@/lib/host-mapping-target";
import type { HostMapping } from "@/types";
import { normalizeHostLike } from "./model";

const key: InjectionKey<ReturnType<typeof provideP2pActivity>> =
  Symbol("p2p-activity");
export const useP2pActivity = () => inject(key, null);

// One list snapshot regardless of row count, search, grouping or layout.
// The detail dialog takes over polling while open.
export function provideP2pActivity(mappings: () => HostMapping[]) {
  const hosts = computed(
    () =>
      new Set(
        mappings()
          .filter((m) => !m.disabled && isP2pMapping(m))
          .map((m) => normalizeHostLike(m.host)),
      ),
  );
  const open = ref(false);
  const selected = shallowRef<{ host: string; title: string }>();
  const visible = useDocumentVisibility();
  const mounted = ref(true);
  onActivated(() => {
    mounted.value = true;
  });
  onDeactivated(() => {
    mounted.value = false;
    open.value = false;
  });
  const snapshot = shallowRef<Map<string, GatewayP2pApplication>>();
  function updateSnapshot(apps?: GatewayP2pApplication[]) {
    snapshot.value =
      apps &&
      new Map(
        apps
          .filter((app) => app.direct_users > 0)
          .map((app) => [normalizeHostLike(app.host), app]),
      );
  }
  let trigger: HTMLElement | undefined;
  function clearSelection() {
    selected.value = undefined;
    trigger = undefined;
  }
  function inspect(host: string, title: string, element: HTMLElement) {
    trigger = element;
    selected.value = { host, title: title || host };
    open.value = true;
  }
  function restoreFocus(event: Event) {
    if (trigger?.isConnected) {
      event.preventDefault();
      trigger.focus({ preventScroll: true });
    }
    clearSelection();
  }
  watch(hosts, (allowed) => {
    if (selected.value && !allowed.has(selected.value.host)) open.value = false;
  });
  watch(
    () =>
      mounted.value &&
      visible.value === "visible" &&
      hosts.value.size > 0 &&
      !open.value,
    (run, _, cleanup) => {
      if (!run) {
        if (!open.value || !mounted.value || visible.value !== "visible")
          snapshot.value = undefined;
        return;
      }
      const controller = new AbortController();
      let timer: ReturnType<typeof setTimeout> | undefined;
      cleanup(() => {
        controller.abort();
        clearTimeout(timer);
      });
      async function refresh() {
        try {
          const apps = await gatewayP2pApi.activity(controller.signal);
          if (controller.signal.aborted) return;
          updateSnapshot(apps);
        } catch {
          if (controller.signal.aborted) return;
          snapshot.value = undefined;
        }
        timer = setTimeout(refresh, snapshot.value ? 2000 : 5000);
      }
      void refresh();
    },
    { immediate: true },
  );
  const activity = {
    open,
    selected,
    hosts,
    snapshot,
    updateSnapshot,
    inspect,
    restoreFocus,
  };
  provide(key, activity);
  return activity;
}
