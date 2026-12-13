<template>
  <Dialog :open="open" @update:open="emit('update:open', $event)">
    <DialogContent
      class="flex max-w-[calc(100vw-2rem)] max-h-[85vh] flex-col overflow-hidden sm:max-w-[820px]"
    >
      <DialogHeader class="shrink-0">
        <div
          class="flex min-w-0 flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"
        >
          <div class="min-w-0 space-y-1">
            <DialogTitle>{{
              t("admin.subdomainProxy.discoverTitle")
            }}</DialogTitle>
            <DialogDescription>
              {{
                t("admin.subdomainProxy.discoverDescription", {
                  domain,
                })
              }}
            </DialogDescription>
          </div>
          <div
            class="flex w-fit max-w-full min-w-0 self-center items-center gap-2 sm:self-auto"
          >
            <Button
              variant="outline"
              size="icon"
              :aria-label="t('common.settings')"
              class="h-11 w-11 sm:h-9 sm:w-9"
              :disabled="isDiscovering"
              @click="emit('toggleSettings')"
            >
              <SlidersHorizontal class="h-4 w-4" />
            </Button>
            <RefreshButton
              class="h-11 w-auto max-w-[calc(100vw-7rem)] min-w-0 !shrink justify-center overflow-hidden sm:h-9 [&>span]:min-w-0 [&>span]:truncate"
              :label="
                isDiscovering
                  ? t('admin.subdomainProxy.scanning')
                  : t('admin.subdomainProxy.refreshServices')
              "
              :loading="isDiscovering"
              :disabled="isDiscovering"
              @click="emit('scan')"
            />
            <Button
              v-if="isDiscovering"
              class="h-11 sm:h-9"
              variant="outline"
              @click="emit('stopScan')"
            >
              <X class="mr-2 h-4 w-4" />
              {{ t("admin.subdomainProxy.cancel") }}
            </Button>
          </div>
        </div>
        <label class="flex w-fit cursor-pointer items-center gap-2 text-sm">
          <input
            v-model="onlyHttp200"
            type="checkbox"
            class="h-4 w-4 accent-primary"
          />
          {{ t("admin.scanTargets.onlyHttp200") }}
        </label>
        <ScanDiscoveryTargetsSettings
          ref="settingsRef"
          v-show="isSettingsOpen"
          class="mt-3"
        />
      </DialogHeader>

      <div class="flex-1 min-h-0 overflow-auto">
        <div class="py-2">
          <div
            v-if="
              isDiscovering &&
              (!discoveredData || discoveredData.services.length === 0)
            "
            class="flex flex-col items-center justify-center py-16 space-y-4"
          >
            <RefreshCw class="h-8 w-8 animate-spin text-muted-foreground" />
            <p class="text-sm text-muted-foreground">
              {{ t("admin.subdomainProxy.probing") }}
            </p>
          </div>

          <div
            v-else-if="
              !isDiscovering &&
              discoveredData &&
              discoveredData.services.length === 0
            "
            class="text-center py-16 text-muted-foreground"
          >
            {{
              onlyHttp200
                ? t("admin.scanTargets.noHttp200")
                : discoveredData.foundServices > 0
                  ? t("admin.scanTargets.allConfigured")
                  : t("admin.subdomainProxy.discoverEmpty")
            }}
          </div>

          <div
            v-else-if="discoveredData && discoveredData.services.length > 0"
            class="rounded-md border bg-background"
          >
            <Table
              class="min-w-[42rem] table-fixed"
              container-class="overflow-visible"
            >
              <TableHeader
                class="sticky top-0 z-10 bg-background shadow-sm [&_th]:sticky [&_th]:top-0 [&_th]:z-10 [&_th]:bg-background"
              >
                <TableRow>
                  <TableHead class="w-11 text-center">
                    <input
                      type="checkbox"
                      :aria-label="t('common.selectAll')"
                      class="h-4 w-4 cursor-pointer"
                      :checked="isAllSelected"
                      @change="emitToggleAll"
                    />
                  </TableHead>
                  <TableHead v-if="showHostColumn" class="w-[100px]">
                    {{ t("admin.subdomainProxy.discoverColumns.host") }}
                  </TableHead>
                  <TableHead class="w-16">{{
                    t("admin.subdomainProxy.discoverColumns.port")
                  }}</TableHead>
                  <TableHead class="w-[88px]">{{
                    t("admin.subdomainProxy.discoverColumns.status")
                  }}</TableHead>
                  <TableHead class="w-[170px]">{{
                    t("admin.subdomainProxy.discoverColumns.serviceId")
                  }}</TableHead>
                  <TableHead class="w-72">
                    {{
                      t(
                        "admin.subdomainProxy.discoverColumns.suggestedSubdomain",
                      )
                    }}
                  </TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                <TableRow
                  v-for="svc in discoveredData.services"
                  :key="svc.serviceKey"
                >
                  <TableCell class="text-center">
                    <input
                      v-model="selectedServicesModel"
                      type="checkbox"
                      :aria-label="
                        t('common.selectItem', {
                          item: `${resolveDiscoveredServiceHost(svc, discoveredData.host)}:${svc.port}`,
                        })
                      "
                      class="h-4 w-4 cursor-pointer"
                      :value="svc"
                    />
                  </TableCell>
                  <TableCell
                    v-if="showHostColumn"
                    class="max-w-[100px] font-mono text-xs text-muted-foreground"
                  >
                    <span
                      class="block max-w-full truncate"
                      :title="
                        resolveDiscoveredServiceHost(svc, discoveredData.host)
                      "
                    >
                      {{
                        resolveDiscoveredServiceHost(svc, discoveredData.host)
                      }}
                    </span>
                  </TableCell>
                  <TableCell class="font-medium">{{ svc.port }}</TableCell>
                  <TableCell>
                    <span
                      v-if="svc.requiresBasicAuth"
                      class="text-amber-600 bg-amber-500/10 text-xs px-2 py-0.5 rounded"
                    >
                      Basic Auth
                    </span>
                    <span
                      v-else-if="svc.httpStatus === 401"
                      class="text-amber-600 bg-amber-500/10 text-xs px-2 py-0.5 rounded"
                    >
                      {{ t("admin.subdomainProxy.authRequiredShort") }}
                    </span>
                    <span
                      v-else
                      class="text-green-600 bg-green-500/10 text-xs px-2 py-0.5 rounded"
                    >
                      {{ svc.httpStatus }}
                    </span>
                  </TableCell>
                  <TableCell class="max-w-[170px] text-sm">
                    <span
                      class="block max-w-full truncate"
                      :title="
                        svc.detail.label ||
                        svc.detail.name ||
                        t('admin.subdomainProxy.unknownService')
                      "
                    >
                      {{
                        svc.detail.label ||
                        svc.detail.name ||
                        t("admin.subdomainProxy.unknownService")
                      }}
                    </span>
                  </TableCell>
                  <TableCell>
                    <div
                      class="flex w-full min-w-0 items-stretch rounded-md border"
                    >
                      <Input
                        aria-label="service"
                        v-model="svc.suggestedSubdomain"
                        placeholder="service"
                        class="h-8 min-w-0 flex-1 rounded-none border-0 text-sm shadow-none focus-visible:ring-0"
                        :class="{
                          'border-destructive focus-visible:ring-destructive':
                            selectedServices.includes(svc) &&
                            !svc.suggestedSubdomain.trim(),
                        }"
                      />
                      <div
                        class="flex max-w-36 shrink-0 items-center truncate border-l bg-muted/30 px-3 text-xs text-muted-foreground"
                        :title="domain"
                      >
                        .{{ domain }}
                      </div>
                    </div>
                  </TableCell>
                </TableRow>
              </TableBody>
            </Table>
          </div>
        </div>
      </div>

      <DialogFooter
        class="mt-2 shrink-0 items-center sm:flex-nowrap sm:justify-between"
      >
        <div class="flex w-full items-center gap-3 sm:min-w-0 sm:flex-1">
          <span class="text-sm text-muted-foreground">
            <template v-if="discoveredData">
              {{
                t("admin.subdomainProxy.selectedItems", {
                  count: `${selectedServices.length}/${discoveredData.services.length}`,
                })
              }}
            </template>
          </span>
          <Select
            v-if="groups.length > 0"
            v-model="groupModel"
            :disabled="isSavingMappings"
          >
            <SelectTrigger
              class="h-9 w-[160px]"
              :aria-label="t('admin.subdomainProxy.groupName')"
            >
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="__ungrouped__">
                {{ t("admin.subdomainProxy.ungrouped") }}
              </SelectItem>
              <SelectItem
                v-for="group in groups"
                :key="group.id"
                :value="group.id"
              >
                {{ group.name }}
              </SelectItem>
            </SelectContent>
          </Select>
        </div>
        <div class="flex shrink-0 items-center gap-2">
          <Button variant="outline" @click="emit('cancel')">
            {{ t("admin.subdomainProxy.cancel") }}
          </Button>
          <Button
            :disabled="
              selectedServices.length === 0 ||
              !isSelectionValid ||
              isSavingMappings
            "
            @click="emit('save')"
          >
            {{ t("admin.subdomainProxy.addSelected") }}
          </Button>
        </div>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>

<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { RefreshCw, SlidersHorizontal, X } from "lucide-vue-next";
import { Button } from "@/components/ui/button";
import RefreshButton from "@/components/RefreshButton.vue";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import ScanDiscoveryTargetsSettings from "@/components/ScanDiscoveryTargetsSettings.vue";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import type { DiscoveredHostResponse, DiscoveredHostService } from "./model";
import { resolveDiscoveredServiceHost } from "./model";
import { type ScanDiscoverProgress } from "@/lib/api/scan";
import type { HostMappingGroup } from "@/types";

const props = defineProps<{
  discoverProgress: ScanDiscoverProgress | null;
  discoveredData: DiscoveredHostResponse | null;
  domain: string;
  groupId: string | null;
  groups: HostMappingGroup[];
  isAllSelected: boolean;
  isDiscovering: boolean;
  isSavingMappings: boolean;
  isSelectionValid: boolean;
  isSettingsOpen: boolean;
  open: boolean;
  selectedServices: DiscoveredHostService[];
  showHostColumn: boolean;
}>();

const emit = defineEmits<{
  cancel: [];
  save: [];
  scan: [];
  stopScan: [];
  toggleAll: [checked: boolean];
  toggleSettings: [];
  "update:open": [open: boolean];
  "update:groupId": [groupId: string | null];
  "update:selectedServices": [services: DiscoveredHostService[]];
}>();

const onlyHttp200 = defineModel<boolean>("onlyHttp200", { required: true });
const { t } = useI18n();
const settingsRef = ref<InstanceType<
  typeof ScanDiscoveryTargetsSettings
> | null>(null);

const selectedServicesModel = computed({
  get: () => props.selectedServices,
  set: (value: DiscoveredHostService[]) => {
    emit("update:selectedServices", value);
  },
});
const groupModel = computed({
  get: () => props.groupId ?? "__ungrouped__",
  set: (value: string) =>
    emit("update:groupId", value === "__ungrouped__" ? null : value),
});

const emitToggleAll = (event: Event) => {
  emit("toggleAll", (event.target as HTMLInputElement).checked);
};

defineExpose({
  ensureSaved: () => settingsRef.value?.ensureSaved(),
  loadTargets: () => settingsRef.value?.loadTargets(),
});
</script>
