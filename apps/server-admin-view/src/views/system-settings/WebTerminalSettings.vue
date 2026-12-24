<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, useId, watch } from "vue";
import { Info, TriangleAlert } from "lucide-vue-next";
import { useRouter } from "vue-router";
import { useI18n } from "vue-i18n";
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
import FloatingActionDock from "@admin-shared/components/common/FloatingActionDock.vue";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import RefreshButton from "@/components/RefreshButton.vue";
import { toast } from "@admin-shared/utils/toast";
import {
  TerminalAccessAPI,
  terminalAccessErrorKey,
  type WebTerminalSettings,
} from "@/lib/api/terminal-access";
import { useTerminalAccessStore } from "@/store/terminal-access";

const { t } = useI18n();
const router = useRouter();
const access = useTerminalAccessStore();
const id = useId();
const settings = ref<WebTerminalSettings | null>(null);
const enabled = ref(true);
const lanOnly = ref(false);
const canChangeLan = computed(
  () => access.isCurrent && access.status?.canChangeLanOnly === true,
);
const changingLan = computed(
  () => !!settings.value && lanOnly.value !== !!settings.value.lanOnly,
);
watch(canChangeLan, (allowed) => {
  if (!allowed) lanOnly.value = !!settings.value?.lanOnly;
});
const loading = ref(false);
const saving = ref(false);
const error = ref("");
let disposed = false;
const dirty = computed(
  () =>
    settings.value !== null &&
    (enabled.value !== settings.value.enabled || changingLan.value),
);
const canSave = computed(
  () =>
    dirty.value &&
    access.isCurrent &&
    !loading.value &&
    !saving.value &&
    (!changingLan.value || canChangeLan.value),
);
const back = () => router.push({ path: "/system", query: { tab: "features" } });
watch(
  () => access.restricted,
  (denied) => {
    if (denied) {
      settings.value = null;
      void back();
    }
  },
  { immediate: true },
);
function apply(value: WebTerminalSettings) {
  settings.value = value;
  enabled.value = value.enabled;
  lanOnly.value = !!value.lanOnly;
}
// A layout poll may supersede the page's own request, including at mount.
watch(
  () => access.status,
  (current) => {
    if (current && access.isCurrent && !dirty.value && !saving.value)
      apply(current);
  },
);
async function load() {
  if (loading.value || saving.value) return;
  loading.value = true;
  error.value = "";
  try {
    await access.refresh();
    if (!disposed && access.isCurrent && access.status) apply(access.status);
  } catch (cause) {
    error.value = t(terminalAccessErrorKey(cause));
  } finally {
    loading.value = false;
  }
}
async function save() {
  if (!settings.value || !canSave.value) return;
  const publish = access.beginSave();
  saving.value = true;
  error.value = "";
  try {
    const value = await TerminalAccessAPI.update({
      enabled: enabled.value,
      ...(changingLan.value ? { lanOnly: lanOnly.value } : {}),
      revision: settings.value.revision,
    });
    if (disposed || access.restricted) return;
    if (!publish(value)) await access.refresh();
    if (!disposed && access.isCurrent && access.status) {
      apply(access.status);
      toast.success(t("admin.webTerminalSettings.saved"));
    }
  } catch (cause) {
    error.value = t(terminalAccessErrorKey(cause));
  } finally {
    saving.value = false;
  }
}
onMounted(load);
onUnmounted(() => {
  disposed = true;
});
</script>

<template>
  <div class="space-y-5">
    <Breadcrumb
      ><BreadcrumbList>
        <BreadcrumbItem
          ><BreadcrumbLink href="#/system">{{
            t("admin.smartConnectSettings.systemSettings")
          }}</BreadcrumbLink></BreadcrumbItem
        >
        <BreadcrumbSeparator />
        <BreadcrumbItem
          ><BreadcrumbLink href="#/system?tab=features">{{
            t("admin.smartConnectSettings.features")
          }}</BreadcrumbLink></BreadcrumbItem
        >
        <BreadcrumbSeparator />
        <BreadcrumbItem
          ><BreadcrumbPage>{{
            t("admin.nav.webTerminal")
          }}</BreadcrumbPage></BreadcrumbItem
        >
      </BreadcrumbList></Breadcrumb
    >
    <Card class="border-border/50 shadow-none">
      <CardHeader class="space-y-4">
        <div
          class="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between"
        >
          <div class="space-y-1.5">
            <CardTitle class="text-xl tracking-tight">{{
              t("admin.nav.webTerminal")
            }}</CardTitle>
            <CardDescription class="max-w-2xl leading-6">{{
              t("admin.webTerminalSettings.description")
            }}</CardDescription>
          </div>
          <RefreshButton
            :loading="loading"
            :disabled="saving || loading"
            @click="load"
          />
        </div>
      </CardHeader>
      <CardContent class="space-y-5">
        <p
          v-if="loading && !settings"
          role="status"
          class="text-sm text-muted-foreground"
        >
          {{ t("admin.webTerminalSettings.loading") }}
        </p>
        <div
          v-if="error"
          role="alert"
          class="rounded-xl border border-destructive/25 bg-destructive/5 px-5 py-4 text-sm text-destructive"
        >
          {{ error }}
        </div>
        <form v-if="settings" class="space-y-5" @submit.prevent="save">
          <div
            class="rounded-2xl border border-border/60 bg-muted/10 px-4 py-4"
          >
            <div class="flex items-start justify-between gap-4">
              <Label :for="`${id}-enabled`" class="text-base font-medium">{{
                t("admin.webTerminalSettings.enabled")
              }}</Label>
              <Switch
                :id="`${id}-enabled`"
                v-model="enabled"
                class="mt-0.5 shrink-0"
                :disabled="saving || loading"
              />
            </div>
          </div>
          <div
            v-if="settings.canChangeLanOnly != null"
            class="space-y-3 rounded-2xl border border-border/60 bg-muted/10 p-4"
          >
            <div class="flex items-start justify-between gap-4">
              <div class="space-y-1.5">
                <Label :for="`${id}-lan-only`" class="text-base font-medium">{{
                  t("admin.webTerminalSettings.lanOnly")
                }}</Label>
                <div
                  :id="`${id}-lan-hint`"
                  class="space-y-1 text-sm leading-6 text-muted-foreground"
                >
                  <p>{{ t("admin.webTerminalSettings.lanHint") }}</p>
                  <p
                    v-if="!canChangeLan"
                    role="status"
                    class="flex items-start gap-2 pt-1 text-foreground"
                  >
                    <Info aria-hidden="true" class="mt-1 size-4 shrink-0" />
                    {{
                      t(
                        access.status?.lanSourceUnavailable
                          ? "admin.webTerminalSettings.lanUnavailable"
                          : "admin.webTerminalSettings.lanRequired",
                      )
                    }}
                  </p>
                  <p
                    v-else-if="enabled && changingLan"
                    role="status"
                    class="flex items-start gap-2 pt-1 font-medium text-amber-800 dark:text-amber-300"
                  >
                    <TriangleAlert
                      aria-hidden="true"
                      class="mt-1 size-4 shrink-0"
                    />
                    {{
                      t(
                        lanOnly
                          ? "admin.webTerminalSettings.lanDisconnect"
                          : "admin.webTerminalSettings.lanRelax",
                      )
                    }}
                  </p>
                </div>
              </div>
              <Switch
                :id="`${id}-lan-only`"
                v-model="lanOnly"
                class="mt-0.5 shrink-0"
                :aria-describedby="`${id}-lan-hint`"
                :disabled="saving || loading || !canChangeLan"
              />
            </div>
          </div>
          <div class="overflow-hidden rounded-xl border border-border/60">
            <FloatingActionDock
              :active="Boolean(dirty)"
              inline-class="space-y-4 p-5"
            >
              <template #inline>
                <div
                  class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"
                >
                  <p
                    v-if="settings.enabled && !enabled"
                    class="text-sm leading-6 text-muted-foreground"
                  >
                    {{ t("admin.webTerminalSettings.enabledHint") }}
                  </p>
                  <div class="flex gap-3 sm:ml-auto">
                    <Button
                      type="button"
                      variant="outline"
                      :disabled="saving"
                      @click="back"
                      >{{ t("admin.webTerminalSettings.cancel") }}</Button
                    >
                    <Button type="submit" :disabled="!canSave">{{
                      t(
                        saving
                          ? "admin.webTerminalSettings.saving"
                          : "admin.webTerminalSettings.save",
                      )
                    }}</Button>
                  </div>
                </div>
              </template>
              <template #floating>
                <Button
                  type="button"
                  variant="outline"
                  :disabled="saving"
                  @click="back"
                  >{{ t("admin.webTerminalSettings.cancel") }}</Button
                >
                <Button type="button" :disabled="!canSave" @click="save">{{
                  t(
                    saving
                      ? "admin.webTerminalSettings.saving"
                      : "admin.webTerminalSettings.save",
                  )
                }}</Button>
              </template>
            </FloatingActionDock>
          </div>
        </form>
      </CardContent>
    </Card>
  </div>
</template>
