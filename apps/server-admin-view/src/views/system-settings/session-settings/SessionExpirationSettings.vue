<script setup lang="ts">
import { useId } from "vue";
import { useI18n } from "vue-i18n";
import SessionDurationFieldRow from "../SessionDurationFieldRow.vue";
import type { SessionSettingsController } from "./useSessionSettingsController";

const props = defineProps<{ controller: SessionSettingsController }>();
const a11yId = useId();
const { t } = useI18n();
const {
  durationUnits,
  form,
  formatDuration,
  isSaving,
  rememberMeTtlSeconds,
  sessionTtlSeconds,
  slidingDurationError,
  slidingSeconds,
} = props.controller;

const expirationModes = ["sliding", "fixed"] as const;
const slidingGroups = [
  {
    label: "normalLogin",
    idle: "session_idle_ttl_seconds",
    max: "session_max_ttl_seconds",
  },
  {
    label: "rememberedLogin",
    idle: "remember_me_idle_ttl_seconds",
    max: "remember_me_max_ttl_seconds",
  },
] as const;
</script>

<template>
  <div class="space-y-3 px-6 py-5">
    <div :id="`${a11yId}-expiration-mode`" class="text-base font-medium">
      {{ t("admin.sessionSettings.expirationOptionsTitle") }}
    </div>
    <div
      role="group"
      :aria-labelledby="`${a11yId}-expiration-mode`"
      class="grid gap-3 sm:grid-cols-2"
    >
      <button
        v-for="mode in expirationModes"
        :key="mode"
        type="button"
        class="rounded-xl border px-4 py-3 text-left transition-colors focus-visible:outline-2 focus-visible:outline-ring disabled:opacity-50"
        :class="
          form.expirationMode === mode
            ? 'border-primary bg-primary/5'
            : 'border-border hover:bg-muted/30'
        "
        :disabled="isSaving"
        :aria-pressed="form.expirationMode === mode"
        @click="form.expirationMode = mode"
      >
        <span class="block text-sm font-medium">{{
          t(`admin.sessionSettings.expirationModes.${mode}`)
        }}</span>
        <span class="mt-1 block text-sm text-muted-foreground">{{
          t(`admin.sessionSettings.expirationModes.${mode}Description`)
        }}</span>
      </button>
    </div>
  </div>

  <template v-if="form.expirationMode === 'sliding'">
    <div
      v-for="group in slidingGroups"
      :key="group.label"
      role="group"
      :aria-labelledby="`${a11yId}-${group.label}`"
      class="space-y-3 px-6 py-5"
    >
      <div :id="`${a11yId}-${group.label}`" class="text-base font-medium">
        {{ t(`admin.sessionSettings.${group.label}`) }}
      </div>
      <SessionDurationFieldRow
        v-for="detail in ['idle', 'max'] as const"
        :key="detail"
        v-model="form.sliding[group[detail]]"
        :title="t(`admin.sessionSettings.${detail}Ttl`)"
        :description="t(`admin.sessionSettings.${detail}TtlDescription`)"
        :units="durationUnits"
        :disabled="isSaving"
        :summary="
          t('admin.sessionSettings.willSaveAs', {
            duration: formatDuration(slidingSeconds[group[detail]]),
          })
        "
        framed
      />
      <p
        v-if="slidingDurationError(group.idle, group.max)"
        class="text-sm text-destructive"
        aria-live="polite"
      >
        {{ t(slidingDurationError(group.idle, group.max)) }}
      </p>
    </div>
  </template>
  <template v-else>
    <SessionDurationFieldRow
      v-model="form.session"
      :title="t('admin.sessionSettings.sessionTtl')"
      :description="t('admin.sessionSettings.sessionTtlDescription')"
      :units="durationUnits"
      :disabled="isSaving"
      :summary="
        t('admin.sessionSettings.willSaveAs', {
          duration: formatDuration(sessionTtlSeconds),
        })
      "
    />

    <SessionDurationFieldRow
      v-model="form.rememberMe"
      :title="t('admin.sessionSettings.rememberMeTtl')"
      :description="t('admin.sessionSettings.rememberMeTtlDescription')"
      :units="durationUnits"
      :disabled="isSaving"
      :summary="
        t('admin.sessionSettings.willSaveAs', {
          duration: formatDuration(rememberMeTtlSeconds),
        })
      "
    />
  </template>
</template>
