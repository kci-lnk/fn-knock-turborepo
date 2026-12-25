<script setup lang="ts">
import { computed, ref, onMounted, onUnmounted } from "vue";
import { useI18n } from "vue-i18n";
import {
  Activity,
  TriangleAlert,
  RefreshCw,
  EthernetPort,
} from "lucide-vue-next";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { Label } from "@/components/ui/label";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  Breadcrumb,
  BreadcrumbList,
  BreadcrumbItem,
  BreadcrumbLink,
  BreadcrumbPage,
  BreadcrumbSeparator,
} from "@/components/ui/breadcrumb";
import {
  Card,
  CardHeader,
  CardTitle,
  CardDescription,
  CardContent,
} from "@/components/ui/card";
import { DDNSAPI, type DDNSStatusPayload } from "@/lib/api/ddns";
import { toast } from "@admin-shared/utils/toast";
import { extractErrorMessage } from "@admin-shared/composables/useAsyncAction";

const { t, locale } = useI18n();
const status = ref<DDNSStatusPayload["ipv6Recovery"]>();
const saving = ref(false);
const loading = ref(false);
const enabled = ref(false);
const device = ref("");
const valid = computed(
  () => !enabled.value || status.value?.interfaces.includes(device.value),
);
const dirty = computed(
  () =>
    enabled.value !== status.value?.enabled ||
    (enabled.value && device.value !== status.value?.interfaceName),
);
const exclusions = computed(() => {
  const groups = new Map<string, string[]>();
  for (const [name, reason] of Object.entries(
    status.value?.excludedInterfaces ?? {},
  )) {
    const names = groups.get(reason) ?? [];
    names.push(name);
    groups.set(reason, names);
  }
  return Array.from(groups, ([reason, names]) => ({
    reason,
    names: names.join(", "),
  }));
});
const saveLabel = computed(() =>
  saving.value
    ? "admin.ddns.saving"
    : enabled.value === status.value?.enabled
      ? "common.save"
      : enabled.value
        ? "admin.ddns.recovery.saveOn"
        : "admin.ddns.recovery.saveOff",
);
const phase = computed(() =>
  status.value?.enabled ? status.value.phase : "off",
);
const time = (seconds: number) =>
  new Date(seconds * 1000).toLocaleString(locale.value, {
    month: "numeric",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
function reset() {
  enabled.value = !!status.value?.enabled;
  device.value = status.value?.interfaceName || status.value?.detected || "";
}
async function load(manual = false) {
  if (loading.value || saving.value) return;
  loading.value = true;
  try {
    const next = (
      await DDNSAPI.getStatus(
        manual ? { refreshRecoveryInterfaces: true } : undefined,
      )
    ).ipv6Recovery;
    const keep = !!status.value && dirty.value;
    status.value = next;
    if (!keep) reset();
  } catch (error) {
    if (manual)
      toast.error(
        extractErrorMessage(error, t("admin.fnosSettings.loadFailed")),
      );
  } finally {
    loading.value = false;
  }
}
async function save() {
  if (
    !status.value ||
    saving.value ||
    loading.value ||
    !valid.value ||
    !dirty.value
  )
    return;
  saving.value = true;
  try {
    const draft = {
      enabled: enabled.value,
      interfaceName: enabled.value ? device.value : status.value.interfaceName,
    };
    await DDNSAPI.saveSettings({ ipv6Recovery: draft });
    status.value = {
      ...status.value,
      ...draft,
      phase: "idle",
      checkedAt: null,
      cooldownUntil: null,
      lastResult: null,
    };
    reset();
    toast.success(t("admin.ddns.recovery.saved"));
  } catch (error) {
    toast.error(extractErrorMessage(error, t("admin.fnosSettings.saveFailed")));
  } finally {
    saving.value = false;
  }
}
let timer: ReturnType<typeof setInterval>;
onMounted(() => {
  void load(true);
  timer = setInterval(() => {
    if (!document.hidden) void load();
  }, 15000);
});
onUnmounted(() => clearInterval(timer));
</script>

<template>
  <div class="mx-auto w-full max-w-4xl space-y-5">
    <Breadcrumb>
      <BreadcrumbList>
        <BreadcrumbItem>
          <BreadcrumbLink href="#/system">{{
            t("admin.fnosCertificateSync.systemSettings")
          }}</BreadcrumbLink>
        </BreadcrumbItem>
        <BreadcrumbSeparator />
        <BreadcrumbItem>
          <BreadcrumbLink href="#/system?tab=fnos">{{
            t("admin.fnosCertificateSync.fnos")
          }}</BreadcrumbLink>
        </BreadcrumbItem>
        <BreadcrumbSeparator />
        <BreadcrumbItem>
          <BreadcrumbPage>{{ t("admin.ddns.recovery.title") }}</BreadcrumbPage>
        </BreadcrumbItem>
      </BreadcrumbList>
    </Breadcrumb>
    <Card class="gap-0 overflow-hidden py-0 shadow-none">
      <CardHeader
        class="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 border-b p-5 sm:grid-cols-[auto_minmax(0,1fr)_auto] sm:p-6"
      >
        <div
          class="row-span-2 hidden size-10 items-center justify-center rounded-lg bg-muted sm:flex"
        >
          <Activity class="size-5" aria-hidden="true" />
        </div>
        <CardTitle class="text-lg tracking-tight">{{
          t("admin.ddns.recovery.title")
        }}</CardTitle>
        <Button
          variant="ghost"
          size="icon"
          class="-my-1.5 -mr-2 size-10 text-muted-foreground sm:row-span-2 sm:m-0"
          :title="t('common.refreshStatus')"
          :aria-label="t('common.refreshStatus')"
          :disabled="saving || loading"
          @click="load(true)"
        >
          <RefreshCw
            class="size-4"
            :class="{ 'motion-safe:animate-spin': loading }"
          />
        </Button>
        <CardDescription
          class="col-span-2 text-pretty leading-relaxed sm:col-span-1"
        >
          {{ t("admin.ddns.recovery.description") }}
        </CardDescription>
      </CardHeader>
      <CardContent v-if="status" class="p-0">
        <div class="space-y-5 p-5 sm:p-6">
          <div class="flex min-h-9 items-center justify-between gap-3">
            <Label
              class="min-h-9 cursor-pointer text-base"
              for="ddns-recovery"
              >{{ t("admin.ddns.recovery.enable") }}</Label
            >
            <Switch
              id="ddns-recovery"
              v-model="enabled"
              :disabled="saving || (!enabled && !status.interfaces.length)"
            />
          </div>
          <div
            v-if="enabled"
            class="grid gap-3 sm:grid-cols-[1fr_minmax(13rem,38%)] sm:items-center"
          >
            <div class="space-y-1">
              <Label class="text-sm" for="ddns-recovery-device">{{
                t("admin.ddns.recovery.device")
              }}</Label>
              <p
                id="recovery-hint"
                class="text-sm leading-relaxed text-muted-foreground"
              >
                {{ t("admin.ddns.recovery.hint") }}
              </p>
            </div>
            <Select v-model="device" :disabled="saving">
              <SelectTrigger
                id="ddns-recovery-device"
                aria-describedby="recovery-hint"
                class="w-full min-h-10"
              >
                <EthernetPort class="size-4 shrink-0 text-muted-foreground" />
                <SelectValue
                  class="flex-1 text-left"
                  :placeholder="t('admin.ddns.recovery.choose')"
                />
              </SelectTrigger>
              <SelectContent
                ><SelectItem
                  v-for="name in status.interfaces"
                  :key="name"
                  :value="name"
                  >{{ name
                  }}{{
                    name === status.detected
                      ? " · " + t("admin.ddns.recovery.auto")
                      : ""
                  }}</SelectItem
                ></SelectContent
              >
            </Select>
          </div>
          <div
            v-if="!valid || !status.interfaces.length"
            role="alert"
            class="space-y-2 text-sm leading-relaxed"
          >
            <p class="text-destructive">
              {{
                t(
                  status.discoveryError
                    ? "admin.ddns.recovery.discovery." + status.discoveryError
                    : status.interfaces.length
                      ? "admin.ddns.recovery.blocked"
                      : "admin.ddns.recovery.noInterface",
                )
              }}
            </p>
            <template v-if="!status.discoveryError">
              <p class="text-muted-foreground">
                {{ t("admin.ddns.recovery.requirements") }}
              </p>
              <ul
                v-if="exclusions.length"
                class="space-y-1 text-muted-foreground"
              >
                <li
                  v-for="item in exclusions"
                  :key="item.reason"
                  class="wrap-anywhere"
                >
                  <span class="font-medium text-foreground">{{
                    item.names
                  }}</span>
                  · {{ t("admin.ddns.recovery.excluded." + item.reason) }}
                </li>
              </ul>
            </template>
          </div>
          <div
            v-if="enabled"
            class="flex gap-2.5 rounded-lg border border-amber-500/25 bg-amber-500/5 px-4 py-3 text-sm leading-relaxed text-amber-950 dark:text-amber-100"
          >
            <TriangleAlert
              class="mt-0.5 size-4 shrink-0 text-amber-700 dark:text-amber-400"
              aria-hidden="true"
            />
            <div class="space-y-1">
              <p class="font-medium">{{ t("admin.ddns.recovery.risk") }}</p>
              <p class="text-pretty">{{ t("admin.ddns.recovery.warning") }}</p>
            </div>
          </div>
        </div>
        <div
          v-if="dirty"
          class="grid grid-cols-2 items-center gap-2 border-t bg-muted/20 px-5 py-4 sm:grid-cols-[1fr_auto_auto] sm:px-6"
        >
          <span
            role="status"
            class="col-span-2 mb-1 text-sm text-muted-foreground sm:col-span-1 sm:mb-0"
            >{{ t("admin.ddns.recovery.pending") }}</span
          >
          <Button
            class="min-h-10"
            variant="outline"
            :disabled="saving"
            @click="reset"
            >{{ t("common.cancel") }}</Button
          >
          <Button
            class="min-h-10"
            :disabled="saving || loading || !valid"
            @click="save"
            >{{ t(saveLabel) }}</Button
          >
        </div>
        <div
          v-else-if="status.enabled"
          class="flex flex-wrap items-center gap-x-4 gap-y-2 border-t bg-muted/20 px-5 py-4 text-sm sm:px-6"
          role="status"
        >
          <span class="inline-flex items-center gap-2 font-medium"
            ><span
              class="size-2 rounded-full"
              :class="
                phase === 'healthy'
                  ? 'bg-emerald-500'
                  : phase === 'paused' || phase === 'idle'
                    ? 'bg-muted-foreground'
                    : 'bg-amber-500'
              "
            />{{ t("admin.ddns.recovery." + phase) }}</span
          >
          <span v-if="status.checkedAt" class="text-muted-foreground">{{
            t("admin.ddns.recovery.checked", { time: time(status.checkedAt) })
          }}</span>
          <span v-if="status.lastResult" class="text-muted-foreground">{{
            t("admin.ddns.recovery.result", {
              result: t("admin.ddns.recovery." + status.lastResult),
            })
          }}</span>
          <span v-if="status.cooldownUntil" class="text-muted-foreground">{{
            t("admin.ddns.recovery.cooldown", {
              time: time(status.cooldownUntil),
            })
          }}</span>
        </div>
      </CardContent>
      <CardContent
        v-else
        class="p-5 text-sm text-muted-foreground"
        role="status"
        >{{
          t(loading ? "common.loading" : "admin.ddns.recovery.unavailable")
        }}</CardContent
      >
    </Card>
  </div>
</template>
