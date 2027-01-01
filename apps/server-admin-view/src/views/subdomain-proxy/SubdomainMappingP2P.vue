<script setup lang="ts">
import { useI18n } from "vue-i18n";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import { useConfigStore } from "@/store/config";
import { isReverseProxySubdomainMode } from "@/lib/reverse-proxy-submode";
import type { SubdomainMappingDialogProps } from "./subdomain-mapping-dialog-contract";

defineProps<{ dialog: SubdomainMappingDialogProps }>();
const config = useConfigStore();
const { t } = useI18n();
</script>

<template>
  <div
    v-if="isReverseProxySubdomainMode(config.config)"
    class="flex items-center justify-between gap-4 rounded-lg border px-4 py-3"
  >
    <Label for="p2p-enabled" :title="t('admin.subdomainProxy.p2p.hint')">{{
      t("admin.subdomainProxy.p2p.title")
    }}</Label>
    <Switch
      id="p2p-enabled"
      :model-value="dialog.mappingForm.p2p_enabled === true"
      @update:model-value="dialog.updateMappingForm({ p2p_enabled: $event })"
    />
  </div>
</template>
