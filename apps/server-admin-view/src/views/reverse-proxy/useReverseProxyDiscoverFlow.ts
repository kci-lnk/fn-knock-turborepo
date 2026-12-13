import {
  buildDiscoveredServiceTargetKey,
  buildMappingTargetKey,
} from "@/lib/discovery-target";
import { computed, nextTick, ref, type ComputedRef, type Ref } from "vue";
import { ScanAPI } from "@/lib/api/scan";
import {
  type DiscoveredServiceInfo,
  type ScanDiscoverPollEvent,
  type ScanDiscoverResponse,
} from "@/lib/api/scan";
import type { ProxyMapping } from "@/types";
import { useAsyncAction } from "@admin-shared/composables/useAsyncAction";
import { useDiscoverServicesSelection } from "@admin-shared/composables/useDiscoverServicesSelection";
import { toast } from "@admin-shared/utils/toast";
import { cleanProxyRoutePath } from "@admin-shared/utils/proxyPathForwarding";
import { buildProxyMapping } from "@admin-shared/utils/proxyMapping";
import { persistProxyMappings } from "@admin-shared/utils/persistProxyMappings";
import {
  createReverseProxyMessages,
  showReverseProxyActionError,
  showReverseProxyDuplicateItemsError,
} from "@admin-shared/utils/reverseProxyFeedback";
import { validateBatchMappingDuplicates } from "@admin-shared/utils/validateProxyMappingDuplicates";

type ReverseProxyMessages = ReturnType<typeof createReverseProxyMessages>;
type Translate = (key: string, params?: Record<string, unknown>) => string;
type DiscoverTargetsSettingsHandle = {
  ensureSaved: () => Promise<string[]> | undefined;
  loadTargets: () => Promise<void> | undefined;
};
type RunAsyncAction = <T>(
  action: () => Promise<T>,
  hooks?: { onFinally?: () => void },
) => Promise<T | undefined>;

const isDiscoverAbortError = (error: unknown): boolean =>
  error instanceof DOMException
    ? error.name === "AbortError"
    : error instanceof Error && error.name === "AbortError";

const discoveryRouteKey = (value: string) => {
  const path = value.trim().split(/[?#]/, 1)[0] ?? "";
  return cleanProxyRoutePath(path.startsWith("/") ? path : `/${path}`);
};

const createEmptyDiscoverResponse = (
  patch: Partial<ScanDiscoverResponse> = {},
): ScanDiscoverResponse => ({
  host: patch.host || "",
  totalPortsScanned: patch.totalPortsScanned || 0,
  foundServices: patch.foundServices || 0,
  scannedHosts: patch.scannedHosts ?? 0,
  scanHostCount: patch.scanHostCount ?? 0,
  scanScope: patch.scanScope ?? null,
  scanCidrs: patch.scanCidrs ?? [],
  intensityMode: patch.intensityMode ?? "auto",
  intensityLevel: patch.intensityLevel ?? "low",
  recommendedLevel: patch.recommendedLevel ?? "low",
  configuredConcurrency: patch.configuredConcurrency ?? 0,
  effectiveConcurrency: patch.effectiveConcurrency ?? 0,
  services: [],
});

const cloneDiscoveredService = (
  service: DiscoveredServiceInfo,
): DiscoveredServiceInfo => ({
  ...service,
  detail: {
    ...service.detail,
    rule: { ...service.detail.rule },
  },
});

export const useReverseProxyDiscoverFlow = ({
  allMappings,
  currentHostname,
  currentPage,
  discoverTargetsSettingsRef,
  messages,
  runSaveAction,
  saveDefaultRoute,
  saveProxyMappings,
  searchQuery,
  translate,
}: {
  allMappings: ComputedRef<ProxyMapping[]>;
  currentHostname: string;
  currentPage: Ref<number>;
  discoverTargetsSettingsRef: Ref<DiscoverTargetsSettingsHandle | null>;
  messages: ReverseProxyMessages;
  runSaveAction: RunAsyncAction;
  saveDefaultRoute: (path: string) => Promise<void>;
  saveProxyMappings: (mappings: ProxyMapping[]) => Promise<void>;
  searchQuery: Ref<string>;
  translate: Translate;
}) => {
  const existingMappingTargets = computed(
    () =>
      new Set(
        allMappings.value
          .map((mapping) => buildMappingTargetKey(mapping.target))
          .filter(Boolean),
      ),
  );
  const isDiscoverSettingsOpen = ref(false);
  let scanGeneration = 0;
  const discoverAbortController = ref<AbortController | null>(null);
  const { isPending: isDiscovering, run: runDiscoverServices } = useAsyncAction(
    {
      onError: (error) => {
        if (isDiscoverAbortError(error)) return;
        showReverseProxyActionError(
          messages.scanFailed,
          error,
          messages.unknownError,
        );
      },
    },
  );
  const {
    open: isDiscoverDialogOpen,
    discoveredData,
    selectedServices,
    isAllSelected,
    isSelectionValid: isDiscoverSelectionValid,
    setAllSelected,
    resetSelection,
    onlyHttp200,
    beginResults,
    addService,
    finishResults,
    openDialog: openDiscoverDialogState,
    closeDialog: closeDiscoverDialog,
  } = useDiscoverServicesSelection<DiscoveredServiceInfo, ScanDiscoverResponse>(
    {
      getKey: (service, host) =>
        buildDiscoveredServiceTargetKey(
          service,
          host?.trim() || currentHostname,
        ),
      isConfigured: (key) => existingMappingTargets.value.has(key),
      getPath: (service) => service.detail.rule.path,
    },
  );

  const showDiscoverHostColumn = computed(() => {
    const hosts = new Set(
      (discoveredData.value?.services || [])
        .map((service) => service.host?.trim())
        .filter(Boolean),
    );
    return hosts.size > 1;
  });
  const resolveDiscoveredServiceHost = (service: DiscoveredServiceInfo) =>
    service.host?.trim() ||
    discoveredData.value?.host?.trim() ||
    currentHostname;

  const appendService = (service: DiscoveredServiceInfo) =>
    addService(cloneDiscoveredService(service), createEmptyDiscoverResponse);

  const applyDiscoverPollEvent = (event: ScanDiscoverPollEvent) => {
    if (event.type === "meta") {
      beginResults(createEmptyDiscoverResponse(event.data));
      return;
    }

    if (event.type === "progress") return;

    if (event.type === "service") {
      appendService(event.data.service);
      return;
    }

    if (event.type === "done") {
      if (!discoveredData.value)
        beginResults(createEmptyDiscoverResponse(event.data));
      for (const service of event.data.services) appendService(service);
      finishResults(event.data);
    }
  };

  const onToggleAllDiscoverSelect = (event: Event) => {
    setAllSelected((event.target as HTMLInputElement).checked);
  };

  const stopDiscoverScan = () => {
    scanGeneration++;
    discoverAbortController.value?.abort();
    discoverAbortController.value = null;
  };

  const dismissDiscoverDialog = () => {
    stopDiscoverScan();
    closeDiscoverDialog(true);
    isDiscoverSettingsOpen.value = false;
  };

  const handleDiscoverDialogOpenChange = (nextOpen: boolean) => {
    if (!nextOpen) {
      dismissDiscoverDialog();
    }
  };

  const triggerScan = async () => {
    if (!isDiscoverDialogOpen.value || isDiscovering.value) return;
    const generation = ++scanGeneration;
    let targetCidrs: string[];
    try {
      await nextTick();
      const selectedCidrs =
        await discoverTargetsSettingsRef.value?.ensureSaved();
      if (
        generation !== scanGeneration ||
        !isDiscoverDialogOpen.value ||
        !selectedCidrs?.length
      )
        return;
      targetCidrs = selectedCidrs;
    } catch {
      return;
    }

    resetSelection();
    discoverAbortController.value?.abort();
    const abortController = new AbortController();
    discoverAbortController.value = abortController;
    await runDiscoverServices(
      () =>
        ScanAPI.discoverPolling(
          { target_cidrs: targetCidrs },
          {
            signal: abortController.signal,
            onEvent: applyDiscoverPollEvent,
          },
        ),
      {
        onFinally: () => {
          if (discoverAbortController.value === abortController) {
            discoverAbortController.value = null;
          }
        },
      },
    );
  };

  const openDiscoverDialog = () => {
    openDiscoverDialogState();
    if (!discoveredData.value) {
      void nextTick().then(() => triggerScan());
    }
  };

  const toggleDiscoverSettings = async () => {
    isDiscoverSettingsOpen.value = !isDiscoverSettingsOpen.value;
    if (isDiscoverSettingsOpen.value) {
      await nextTick();
      void discoverTargetsSettingsRef.value?.loadTargets();
    }
  };

  const saveDiscoveredServices = async () => {
    if (!isDiscoverSelectionValid.value || !discoveredData.value) return;
    const selected = selectedServices.value;
    const candidates = selected.map((service) => ({
      path: discoveryRouteKey(service.detail.rule.path || ""),
      target:
        `http://${resolveDiscoveredServiceHost(service)}:${service.port}/`.trim(),
    }));
    const { duplicatePaths, duplicateTargets } = validateBatchMappingDuplicates(
      allMappings.value.map(({ path, target }) => ({
        path: discoveryRouteKey(path),
        target,
      })),
      candidates,
    );

    if (duplicatePaths.length > 0) {
      showReverseProxyDuplicateItemsError(
        messages.duplicateItems(
          translate("admin.reverseProxy.duplicatePathLabel"),
          duplicatePaths,
        ),
      );
      return;
    }
    if (duplicateTargets.length > 0) {
      showReverseProxyDuplicateItemsError(
        messages.duplicateItems(
          translate("admin.reverseProxy.duplicateTargetLabel"),
          duplicateTargets,
        ),
      );
      return;
    }

    stopDiscoverScan();
    await runSaveAction(async () => {
      const nextMappings = [...allMappings.value];
      let defaultRoutePath: string | null = null;

      for (const service of selected) {
        const rule = service.detail.rule;
        const mapping = buildProxyMapping({
          path: rule.path,
          target: `http://${resolveDiscoveredServiceHost(service)}:${service.port}/`,
          rewrite_html: rule.rewrite_html,
          use_auth: rule.use_auth,
          use_root_mode: rule.use_root_mode,
          strip_path: rule.strip_path,
        });
        nextMappings.push(mapping);

        if (service.detail.isDefault) {
          defaultRoutePath = mapping.path;
        }
      }

      await persistProxyMappings(
        nextMappings,
        {
          saveMappings: saveProxyMappings,
          saveDefaultRoute,
          resetPage: () => {
            currentPage.value = 1;
          },
          resetSearch: () => {
            searchQuery.value = "";
          },
        },
        {
          defaultRoutePath,
          resetPage: true,
          onAfterPersist: () => {
            toast.success(messages.discoverSaveSuccess(selected.length));
            dismissDiscoverDialog();
          },
        },
      );
    });
  };

  return {
    onlyHttp200,
    discoveredData,
    dismissDiscoverDialog,
    handleDiscoverDialogOpenChange,
    isAllSelected,
    isDiscoverDialogOpen,
    isDiscovering,
    isDiscoverSelectionValid,
    isDiscoverSettingsOpen,
    onToggleAllDiscoverSelect,
    openDiscoverDialog,
    resolveDiscoveredServiceHost,
    saveDiscoveredServices,
    selectedServices,
    showDiscoverHostColumn,
    stopDiscoverScan,
    toggleDiscoverSettings,
    triggerScan,
  };
};
