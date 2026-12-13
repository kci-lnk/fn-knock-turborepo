<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { extractErrorMessage } from "@admin-shared/composables/useAsyncAction";
import { Button } from "@/components/ui/button";
import { SystemAPI } from "@/lib/api/system";

const props = defineProps<{ result?: string | null }>();
const { t } = useI18n();
const pending = ref(false);
const detail = ref("");
const recovered = ref(false);
let revision = 0;
const retryable = computed(
  () => props.result === "redirect_failed" && !recovered.value,
);
const message = computed(() => {
  if (recovered.value || props.result === "active")
    return t("admin.certConfig.redirectActive");
  if (props.result === "deployed")
    return t("admin.certConfig.saveAndActivateSuccess");
  if (props.result === "superseded") return t("admin.certConfig.superseded");
  if (props.result === "unsupported")
    return t("admin.certConfig.redirectUnsupported");
  if (props.result === "check_failed")
    return t("admin.certConfig.statusUnknown");
  if (retryable.value) return t("admin.certConfig.redirectFailed");
  return "";
});

async function checkRedirect(retry: boolean) {
  const request = ++revision;
  pending.value = true;
  try {
    const data = retry
      ? await SystemAPI.updateAutoHttps({ enabled: true })
      : await SystemAPI.getAutoHttpsDetails();
    if (request !== revision) return;
    recovered.value = data.enabled && data.runtime.status === "active";
    detail.value =
      data.runtime.last_error ||
      (retry ? t("admin.featuresSettings.autoHttpsStartFailed") : "");
  } catch (error) {
    if (request === revision)
      detail.value = extractErrorMessage(
        error,
        t("admin.featuresSettings.autoHttpsStartFailed"),
      );
  } finally {
    if (request === revision) pending.value = false;
  }
}

watch(
  () => props.result,
  () => {
    revision++;
    recovered.value = false;
    detail.value = "";
    pending.value = false;
    if (retryable.value) void checkRedirect(false);
  },
  { immediate: true },
);
</script>

<template>
  <div
    v-if="message"
    role="status"
    class="flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-muted/30 p-4 text-sm"
  >
    <div>
      <p>{{ message }}</p>
      <p v-if="retryable && detail" class="mt-1 text-destructive">
        {{ detail }}
      </p>
    </div>
    <Button
      v-if="retryable"
      size="sm"
      variant="outline"
      :disabled="pending"
      @click="checkRedirect(true)"
    >
      {{ t("admin.certConfig.retryRedirect") }}
    </Button>
  </div>
</template>
