import { buildDiscoveredServiceTargetKey } from "@/lib/discovery-target";
import {
  computed,
  nextTick,
  ref,
  type ComponentPublicInstance,
  type ComputedRef,
} from "vue";
import { useDiscoverServicesSelection } from "@admin-shared/composables/useDiscoverServicesSelection";
import {
  extractErrorMessage,
  useAsyncAction,
} from "@admin-shared/composables/useAsyncAction";
import { toast } from "@admin-shared/utils/toast";
import { ScanAPI } from "@/lib/api/scan";
import {
  type DiscoveredServiceInfo,
  type ScanDiscoverPollEvent,
  type ScanDiscoverProgress,
  type ScanDiscoverResponse,
} from "@/lib/api/scan";
import type { HostMapping } from "@/types";
import {
  buildSuggestedSubdomain,
  buildDiscoveredServiceMappings,
  collectDuplicateValues,
  composeHostFromSubdomain,
  normalizeHostLike,
  type DiscoveredHostResponse,
  type DiscoveredHostService,
  type TranslationParams,
} from "./model";

type RunAsyncAction = <T>(action: () => Promise<T>) => Promise<T | undefined>;

const isDiscoverAbortError = (error: unknown): boolean =>
  error instanceof DOMException
    ? error.name === "AbortError"
    : error instanceof Error && error.name === "AbortError";

type DiscoverDialogHandle = {
  ensureSaved: () => Promise<string[]> | undefined;
  loadTargets: () => Promise<void> | undefined;
};

export const useSubdomainDiscoverFlow = ({
  allMappings,
  canManageNewMappings,
  existingMappingTargets,
  runSaveMappings,
  rootDomainValidationMessage,
  savedRootDomain,
  saveHostMappings,
  translate,
}: {
  allMappings: ComputedRef<HostMapping[]>;
  canManageNewMappings: ComputedRef<boolean>;
  existingMappingTargets: ComputedRef<Set<string>>;
  runSaveMappings: RunAsyncAction;
  rootDomainValidationMessage: ComputedRef<string>;
  savedRootDomain: ComputedRef<string>;
  saveHostMappings: (mappings: HostMapping[]) => Promise<unknown>;
  translate: (key: string, params?: TranslationParams) => string;
}) => {
  const discoverDialogRef = ref<DiscoverDialogHandle | null>(null);
  const discoverGroupId = ref<string | null>(null);
  let scanGeneration = 0;
  const discoverAbortController = ref<AbortController | null>(null);
  const discoverProgress = ref<ScanDiscoverProgress | null>(null);
  const setDiscoverDialogRef = (
    instance: Element | ComponentPublicInstance | null,
  ) => {
    discoverDialogRef.value = instance as DiscoverDialogHandle | null;
  };
  const isDiscoverSettingsOpen = ref(false);

  const { isPending: isDiscovering, run: runDiscoverServices } = useAsyncAction(
    {
      onError: (error) => {
        if (isDiscoverAbortError(error)) return;
        toast.error(translate("admin.subdomainProxy.discoverFailed"), {
          description: extractErrorMessage(
            error,
            translate("admin.subdomainProxy.discoverServicesFailed"),
          ),
        });
      },
    },
  );

  const discoveryHost = (service: DiscoveredHostService) =>
    composeHostFromSubdomain(
      service.suggestedSubdomain,
      savedRootDomain.value,
    ).replace(/^\.+/, "");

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
  } = useDiscoverServicesSelection<
    DiscoveredHostService,
    DiscoveredHostResponse
  >({
    getKey: buildDiscoveredServiceTargetKey,
    isConfigured: (key) => existingMappingTargets.value.has(key),
    getPath: discoveryHost,
  });

  const showDiscoverHostColumn = computed(() => {
    const hosts = new Set(
      (discoveredData.value?.services || [])
        .map((service) => service.host?.trim())
        .filter(Boolean),
    );
    return hosts.size > 1;
  });

  const createEmptyDiscoveredResponse = (
    patch: Partial<ScanDiscoverResponse> = {},
  ): DiscoveredHostResponse => ({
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

  const appendService = (service: DiscoveredServiceInfo) =>
    addService(
      { ...service, suggestedSubdomain: buildSuggestedSubdomain(service) },
      createEmptyDiscoveredResponse,
    );

  const applyDiscoverEvent = (event: ScanDiscoverPollEvent) => {
    if (event.type === "meta") {
      beginResults(createEmptyDiscoveredResponse(event.data));
      return;
    }

    if (event.type === "progress") {
      discoverProgress.value = event.data;
      return;
    }

    if (event.type === "service") {
      appendService(event.data.service);
      return;
    }

    if (event.type === "done") {
      if (!discoveredData.value)
        beginResults(createEmptyDiscoveredResponse(event.data));
      for (const service of event.data.services) appendService(service);
      finishResults(event.data);
    }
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
      const selectedCidrs = await discoverDialogRef.value?.ensureSaved();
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
    discoverProgress.value = null;
    discoverAbortController.value?.abort();
    const abortController = new AbortController();
    discoverAbortController.value = abortController;
    await runDiscoverServices(
      () =>
        ScanAPI.discoverPolling(
          { target_cidrs: targetCidrs },
          {
            signal: abortController.signal,
            onEvent: applyDiscoverEvent,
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

  const stopDiscoverScan = () => {
    scanGeneration++;
    discoverAbortController.value?.abort();
    discoverAbortController.value = null;
  };

  const openDiscoverDialog = () => {
    if (!canManageNewMappings.value) {
      toast.error(translate("admin.subdomainProxy.cannotDiscover"), {
        description:
          rootDomainValidationMessage.value ||
          (!savedRootDomain.value
            ? translate("admin.subdomainProxy.saveRootFirst")
            : translate("admin.subdomainProxy.rootDirtyDiscover")),
      });
      return;
    }

    openDiscoverDialogState();
    if (!discoveredData.value) {
      void nextTick().then(() => triggerScan());
    }
  };

  const toggleDiscoverSettings = async () => {
    isDiscoverSettingsOpen.value = !isDiscoverSettingsOpen.value;
    if (isDiscoverSettingsOpen.value) {
      await nextTick();
      void discoverDialogRef.value?.loadTargets();
    }
  };

  const saveDiscoveredServices = async () => {
    if (
      !isDiscoverSelectionValid.value ||
      !savedRootDomain.value ||
      !discoveredData.value
    ) {
      return;
    }

    const selected = selectedServices.value;
    const candidateHosts = selected.map(discoveryHost);
    const existingHostSet = new Set(
      allMappings.value.map((item) =>
        normalizeHostLike(item.host).replace(/^\.+/, ""),
      ),
    );
    const duplicateHosts = [
      ...new Set([
        ...candidateHosts.filter((host) => existingHostSet.has(host)),
        ...collectDuplicateValues(candidateHosts),
      ]),
    ];

    if (duplicateHosts.length > 0) {
      toast.error(translate("admin.subdomainProxy.duplicateDiscoverHosts"), {
        description: duplicateHosts.join(", "),
      });
      return;
    }

    stopDiscoverScan();
    await runSaveMappings(async () => {
      const next = [
        ...allMappings.value,
        ...buildDiscoveredServiceMappings({
          fallbackHost: discoveredData.value?.host,
          rootDomain: savedRootDomain.value,
          services: selected,
        }).map((mapping) => ({
          ...mapping,
          group_id: discoverGroupId.value,
        })),
      ];

      await saveHostMappings(next);
      toast.success(
        translate("admin.subdomainProxy.addedMappings", {
          count: selected.length,
        }),
      );
      dismissDiscoverDialog();
    });
  };

  return {
    onlyHttp200,
    discoveredData,
    discoverGroupId,
    discoverProgress,
    dismissDiscoverDialog,
    handleDiscoverDialogOpenChange,
    isAllSelected,
    isDiscoverDialogOpen,
    isDiscoverSelectionValid,
    isDiscoverSettingsOpen,
    isDiscovering,
    openDiscoverDialog,
    saveDiscoveredServices,
    selectedServices,
    setDiscoverDialogRef,
    stopDiscoverScan,
    setAllSelected,
    showDiscoverHostColumn,
    toggleDiscoverSettings,
    triggerScan,
  };
};
