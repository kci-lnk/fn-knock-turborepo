<script setup lang="ts">
import { useId } from "vue";
import { useI18n } from "vue-i18n";
import { ChevronRight } from "lucide-vue-next";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import SessionAccessPolicyPanel from "./session-settings/SessionAccessPolicyPanel.vue";
import SessionSettingsActions from "./session-settings/SessionSettingsActions.vue";
import { useSessionSettingsController } from "./session-settings/useSessionSettingsController";

const a11yId = useId();
const { t } = useI18n();
const controller = useSessionSettingsController("access");
const {
  expirationSummary,
  hasSettings,
  isLoading,
  loadError,
  showLoadingSkeleton,
} = controller;
</script>

<template>
  <Card>
    <CardHeader>
      <CardTitle class="text-md">
        {{ t("admin.sessionSettings.title") }}
      </CardTitle>
      <CardDescription class="mt-1.5">
        {{ t("admin.sessionSettings.description") }}
      </CardDescription>
    </CardHeader>

    <CardContent class="divide-y border-t p-0">
      <RouterLink
        :to="{ name: 'SessionExpirationSettings' }"
        class="flex items-center justify-between gap-4 px-6 py-4 transition-colors hover:bg-muted/40 focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
      >
        <span class="min-w-0 text-base font-medium">
          {{ t("admin.sessionSettings.expirationMode") }}
        </span>
        <span
          class="flex max-w-[55%] items-center gap-2 text-right text-sm text-muted-foreground"
        >
          <span v-if="expirationSummary" class="min-w-0">
            {{ expirationSummary }}
          </span>
          <ChevronRight class="size-4 shrink-0" aria-hidden="true" />
        </span>
      </RouterLink>

      <div v-if="isLoading && showLoadingSkeleton" class="space-y-4 p-6">
        <Skeleton class="h-6 w-1/3" />
        <Skeleton class="h-4 w-2/3" />
      </div>
      <div
        v-else-if="loadError"
        class="px-6 py-5 text-sm text-destructive"
        role="alert"
      >
        {{ loadError }}
      </div>
      <SessionAccessPolicyPanel
        v-else-if="hasSettings"
        :controller="controller"
        :mobility-switch-id="`${a11yId}-sessionsettings-1`"
      />
    </CardContent>

    <SessionSettingsActions
      v-if="hasSettings"
      :controller="controller"
      show-status
      class="rounded-b-xl border-t bg-muted/20"
    />
  </Card>
</template>
