import { computed, ref, watch } from "vue";
import { ConfigAPI } from "@/lib/api/config";
import type { SSLStatus } from "@/types";

// Omission keeps the existing certificate selection. An empty string explicitly
// requires an empty active slot, including after a long-running ACME request.
export function activationChoice(status: SSLStatus | null, creating: boolean) {
  return {
    expectedId: status ? status.activeCertId || "" : undefined,
    primary: Boolean(
      creating && status && !status.activeCertId && !status.certificates.length,
    ),
  };
}

export function useActivationChoice(props: {
  open: boolean;
  mode: "create" | "edit";
}) {
  const choice = ref(activationChoice(null, false));
  const activate = ref(false);
  const checking = ref(false);
  const canActivate = computed(() => choice.value.expectedId !== undefined);
  watch(
    () => props.open,
    async (open, _, onCleanup) => {
      if (!open) return;
      let stale = false;
      onCleanup(() => {
        stale = true;
      });
      checking.value = true;
      const status = await ConfigAPI.getSSLStatus().catch(() => null);
      if (stale) return;
      choice.value = activationChoice(status, props.mode === "create");
      activate.value = choice.value.primary;
      checking.value = false;
    },
    { immediate: true },
  );

  return { choice, activate, checking, canActivate };
}
