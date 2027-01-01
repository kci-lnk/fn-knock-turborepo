<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { LoaderCircle, Settings2 } from "lucide-vue-next";
import { useI18n } from "vue-i18n";
import { toast } from "@admin-shared/utils/toast";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { Textarea } from "@/components/ui/textarea";
import {
  gatewayP2pApi,
  type GatewayP2pConfig,
  type GatewayP2pStatus,
} from "@/lib/api/gateway-p2p";

const props = defineProps<{ settings: GatewayP2pConfig | null | undefined }>();
const emit = defineEmits<{ saved: [value: GatewayP2pStatus]; retry: [] }>();
const { t } = useI18n();
const open = ref(false);
const initial = ref<GatewayP2pConfig>();
const mode = ref("builtin");
const urls = ref("");
const saving = ref(false);
const failed = ref(false);

// The monitor refreshes every two seconds. Only copy its settings once per edit.
watch([open, () => props.settings], ([show, settings], [wasOpen]) => {
  if (!show) return;
  if (!wasOpen) {
    initial.value = undefined;
    failed.value = false;
  }
  if (settings && !initial.value) {
    initial.value = { mode: settings.mode, urls: settings.urls };
    mode.value = settings.mode;
    urls.value = settings.mode === "custom" ? settings.urls.join("\n") : "";
  }
});
watch([mode, urls], () => {
  failed.value = false;
});
// Validate the same STUN host/port syntax as the gateway without a network request.
function validAddress(value: string) {
  if (!/^stun:[a-zA-Z0-9.:[\]-]{1,260}$/u.test(value) || value.endsWith(":"))
    return false;
  try {
    const { hostname, port } = new URL("http://" + value.slice(5));
    if (port === "0") return false;
    if (hostname.startsWith("[")) return true;
    const name = hostname.replace(/\.$/u, "");
    return (
      name.length <= 253 &&
      name
        .split(".")
        .every(
          (label) =>
            label.length > 0 &&
            label.length <= 63 &&
            !label.startsWith("-") &&
            !label.endsWith("-"),
        )
    );
  } catch {
    return false;
  }
}
const lines = computed(() => urls.value.split("\n").map((url) => url.trim()));
const customUrls = computed(() => lines.value.filter(Boolean));
const invalidLine = computed(
  () => lines.value.findIndex((url) => url && !validAddress(url)) + 1,
);
const invalid = computed(
  () =>
    mode.value === "custom" &&
    (!customUrls.value.length ||
      customUrls.value.length > 4 ||
      invalidLine.value > 0),
);
const changed = computed(
  () =>
    initial.value &&
    (mode.value !== initial.value.mode ||
      (mode.value === "custom" &&
        customUrls.value.join("\n") !== initial.value.urls.join("\n"))),
);
async function save() {
  if (saving.value || invalid.value || !changed.value) return;
  saving.value = true;
  failed.value = false;
  try {
    const result = await gatewayP2pApi.set({
      mode: mode.value,
      urls: mode.value === "custom" ? customUrls.value : [],
    });
    emit("saved", result);
    open.value = false;
    toast.success(t("admin.subdomainProxy.p2p.saved"));
  } catch {
    failed.value = true;
  } finally {
    saving.value = false;
  }
}
</script>

<template>
  <Dialog :open="open" @update:open="!saving && (open = $event)">
    <DialogTrigger as-child>
      <Button variant="outline" size="sm" class="shrink-0 gap-1.5">
        <Settings2 class="size-4" />
        {{ t("admin.subdomainProxy.p2p.global") }}
      </Button>
    </DialogTrigger>
    <DialogContent
      :show-close-button="!saving"
      class="max-h-[90dvh] overflow-y-auto p-4 sm:max-w-md sm:p-6"
    >
      <DialogHeader class="text-left">
        <DialogTitle>{{ t("admin.subdomainProxy.p2p.global") }}</DialogTitle>
        <DialogDescription class="text-xs">{{
          t("admin.subdomainProxy.p2p.privacy")
        }}</DialogDescription>
      </DialogHeader>
      <template v-if="initial">
        <fieldset
          :disabled="saving"
          class="grid grid-cols-3 rounded-lg bg-muted p-1 text-sm font-medium"
        >
          <legend class="sr-only">STUN</legend>
          <label
            v-for="value in ['builtin', 'custom', 'off']"
            :key="value"
            class="cursor-pointer rounded-md px-2 py-1.5 text-center has-focus-visible:ring-2 has-focus-visible:ring-ring"
            :class="
              mode === value
                ? 'bg-background shadow-sm'
                : 'text-muted-foreground hover:text-foreground'
            "
          >
            <input
              v-model="mode"
              class="sr-only"
              type="radio"
              name="stun-mode"
              :value="value"
            />
            {{ t("admin.subdomainProxy.p2p." + value) }}
          </label>
        </fieldset>
        <div v-if="mode === 'custom'" class="space-y-2">
          <Textarea
            v-model="urls"
            :disabled="saving"
            :aria-invalid="invalid && !!urls.trim()"
            aria-label="STUN URLs"
            aria-describedby="stun-help"
            placeholder="stun:example.com:3478"
            class="min-h-24 resize-y font-mono"
          />
          <p
            id="stun-help"
            class="text-xs text-muted-foreground"
            :class="{ 'text-destructive': invalid && urls.trim() }"
          >
            {{
              invalidLine
                ? t("admin.subdomainProxy.p2p.invalidAddress", {
                    line: invalidLine,
                  })
                : t("admin.subdomainProxy.p2p.help")
            }}
          </p>
        </div>
        <code
          v-else-if="mode === 'builtin'"
          class="text-sm text-muted-foreground"
          >stun:stun.cloudflare.com:3478</code
        >
        <p v-if="failed" role="alert" class="text-sm text-destructive">
          {{ t("admin.subdomainProxy.p2p.error") }}
        </p>
        <DialogFooter class="flex-row justify-end">
          <Button variant="outline" :disabled="saving" @click="open = false">{{
            t("common.cancel")
          }}</Button>
          <Button :disabled="saving || invalid || !changed" @click="save">
            <LoaderCircle v-if="saving" class="size-4 animate-spin" />
            {{ t("common.save") }}
          </Button>
        </DialogFooter>
      </template>
      <div
        v-else-if="settings === null"
        class="flex items-center justify-between gap-2 text-sm"
        role="alert"
      >
        {{ t("admin.subdomainProxy.p2p.loadError") }}
        <Button variant="outline" size="sm" @click="emit('retry')">{{
          t("admin.subdomainProxy.retry")
        }}</Button>
      </div>
      <LoaderCircle
        v-else
        class="mx-auto size-5 animate-spin"
        :aria-label="t('common.loading')"
      />
    </DialogContent>
  </Dialog>
</template>
