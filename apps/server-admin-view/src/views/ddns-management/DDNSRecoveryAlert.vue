<script setup lang="ts">
import { useI18n } from "vue-i18n";
import { Activity, ArrowRight } from "lucide-vue-next";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
defineProps<{ hint: string }>();
const { t } = useI18n();
</script>
<template>
  <Alert
    class="mb-5 flex flex-col items-start gap-2 border-amber-500/30 bg-amber-500/5 px-4 py-3 sm:flex-row sm:items-center sm:justify-between sm:gap-5"
  >
    <div class="flex items-start gap-3">
      <Activity
        class="mt-0.5 size-4 shrink-0 text-amber-700 dark:text-amber-400"
        aria-hidden="true"
      />
      <div class="space-y-1">
        <AlertTitle class="line-clamp-none">{{
          t("admin.ddns.recovery.alertTitle")
        }}</AlertTitle>
        <AlertDescription class="block text-pretty leading-relaxed">{{
          t(
            hint === "dual"
              ? "admin.ddns.recovery.dual"
              : "admin.ddns.recovery.ipv6",
          )
        }}</AlertDescription>
      </div>
    </div>
    <RouterLink
      to="/system/fnos-ipv6-recovery"
      class="ml-7 inline-flex min-h-9 shrink-0 items-center gap-1.5 rounded-md border border-border bg-background px-3 text-sm font-medium text-foreground transition-colors hover:bg-muted focus-visible:ring-2 sm:ml-0"
      >{{ t("admin.ddns.recovery.manage")
      }}<ArrowRight class="size-4" aria-hidden="true"
    /></RouterLink>
  </Alert>
</template>
