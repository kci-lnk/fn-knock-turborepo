<script setup lang="ts">
import { useId } from "vue";
import { useI18n } from "vue-i18n";
import { ChevronRight, Clock3 } from "lucide-vue-next";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Button } from "@/components/ui/button";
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
      <div class="px-6 py-5">
        <Button
          as-child
          variant="outline"
          class="h-auto w-full justify-between gap-3 bg-muted/20 px-4 py-3 text-left"
        >
          <RouterLink :to="{ name: 'SessionExpirationSettings' }">
            <span class="flex min-w-0 flex-1 items-center gap-3">
              <span
                class="flex size-9 shrink-0 items-center justify-center rounded-lg border bg-muted/40"
              >
                <Clock3
                  class="size-4 text-muted-foreground"
                  aria-hidden="true"
                />
              </span>
              <span class="min-w-0 space-y-1 whitespace-normal">
                <span class="block text-sm font-medium">{{
                  t("admin.sessionSettings.expirationMode")
                }}</span>
                <span
                  v-if="expirationSummary"
                  class="block text-xs font-normal text-muted-foreground"
                  >{{ expirationSummary }}</span
                >
              </span>
            </span>
            <ChevronRight
              class="size-4 shrink-0 text-muted-foreground"
              aria-hidden="true"
            />
          </RouterLink>
        </Button>
      </div>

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
