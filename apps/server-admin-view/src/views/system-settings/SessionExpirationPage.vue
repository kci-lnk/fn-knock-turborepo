<script setup lang="ts">
import { useI18n } from "vue-i18n";
import { Info } from "lucide-vue-next";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import {
  Breadcrumb,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbList,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import SessionExpirationSettings from "./session-settings/SessionExpirationSettings.vue";
import SessionSettingsActions from "./session-settings/SessionSettingsActions.vue";
import { useSessionSettingsController } from "./session-settings/useSessionSettingsController";

const { t } = useI18n();
const controller = useSessionSettingsController("expiration");
const { hasSettings, loadError } = controller;
</script>

<template>
  <div class="space-y-6">
    <Breadcrumb>
      <BreadcrumbList>
        <BreadcrumbItem>
          <BreadcrumbLink as-child>
            <RouterLink :to="{ name: 'SystemSettings' }">{{
              t("admin.nav.systemSettings")
            }}</RouterLink>
          </BreadcrumbLink>
        </BreadcrumbItem>
        <BreadcrumbSeparator />
        <BreadcrumbItem>
          <BreadcrumbLink as-child>
            <RouterLink
              :to="{ name: 'SystemSettings', query: { tab: 'session' } }"
              >{{ t("admin.systemSettingsTabs.session") }}</RouterLink
            >
          </BreadcrumbLink>
        </BreadcrumbItem>
        <BreadcrumbSeparator />
        <BreadcrumbItem>
          <BreadcrumbPage>{{
            t("admin.sessionSettings.expirationMode")
          }}</BreadcrumbPage>
        </BreadcrumbItem>
      </BreadcrumbList>
    </Breadcrumb>

    <Card class="border-border/60 shadow-none">
      <CardHeader class="space-y-3">
        <div class="space-y-1.5">
          <CardTitle class="text-xl">{{
            t("admin.sessionSettings.expirationMode")
          }}</CardTitle>
          <CardDescription class="max-w-3xl leading-6">{{
            t("admin.sessionSettings.expirationDescription")
          }}</CardDescription>
        </div>
      </CardHeader>

      <CardContent class="space-y-6">
        <div
          v-if="loadError"
          class="rounded-xl border border-destructive/25 bg-destructive/5 px-5 py-4 text-sm text-destructive"
          role="alert"
        >
          {{ loadError }}
        </div>
        <div
          v-else-if="!hasSettings"
          class="rounded-xl border border-border/60 bg-muted/20 px-5 py-12 text-center text-sm text-muted-foreground"
          role="status"
        >
          {{ t("common.loading") }}
        </div>
        <template v-else>
          <Alert
            class="items-start rounded-xl border-border/70 bg-muted/20 shadow-none"
          >
            <Info class="mt-0.5 size-4 shrink-0" aria-hidden="true" />
            <AlertTitle>{{
              t("admin.sessionSettings.newSessionsOnlyTitle")
            }}</AlertTitle>
            <AlertDescription class="text-sm leading-6">{{
              t("admin.sessionSettings.newSessionsOnlyDescription")
            }}</AlertDescription>
          </Alert>
          <div
            class="divide-y overflow-hidden rounded-xl border border-border/60"
          >
            <SessionExpirationSettings :controller="controller" />
            <SessionSettingsActions :controller="controller" />
          </div>
        </template>
      </CardContent>
    </Card>
  </div>
</template>
