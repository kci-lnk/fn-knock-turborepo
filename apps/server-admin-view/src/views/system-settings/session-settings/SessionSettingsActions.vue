<script setup lang="ts">
import { useI18n } from "vue-i18n";
import { Button } from "@/components/ui/button";
import FloatingActionDock from "@admin-shared/components/common/FloatingActionDock.vue";
import type { SessionSettingsController } from "./useSessionSettingsController";

const props = defineProps<{
  controller: SessionSettingsController;
  showStatus?: boolean;
}>();
const { isDirty, isSaving, resetForm, saveSettings } = props.controller;
const { t } = useI18n();
</script>

<template>
  <div>
    <FloatingActionDock :active="isDirty" inline-class="p-5">
      <template #inline>
        <div
          class="flex flex-wrap items-center gap-3"
          :class="showStatus ? 'justify-between' : 'justify-end'"
        >
          <div v-if="showStatus" class="text-sm text-muted-foreground">
            {{
              t(
                isDirty
                  ? "admin.sessionSettings.unsavedChanges"
                  : "admin.sessionSettings.upToDate",
              )
            }}
          </div>
          <div class="flex flex-wrap gap-3">
            <Button
              variant="outline"
              :disabled="!isDirty || isSaving"
              @click="resetForm"
            >
              {{ t("admin.sessionSettings.discard") }}
            </Button>
            <Button :disabled="!isDirty || isSaving" @click="saveSettings">
              <span
                v-if="isSaving"
                class="size-4 animate-spin rounded-full border-2 border-background border-t-foreground"
                aria-hidden="true"
              />
              {{ t("admin.sessionSettings.saveChanges") }}
            </Button>
          </div>
        </div>
      </template>
    </FloatingActionDock>
  </div>
</template>
