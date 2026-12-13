import { computed, ref, type Ref } from 'vue';

type DiscoveryResult = {
  firstSeenAtMs?: number;
  httpStatus: number;
};

export const useDiscoverServicesSelection = <
  TService extends DiscoveryResult,
  TData extends { services: TService[]; host: string; foundServices: number },
>(options: {
  getPath: (service: TService) => string | null | undefined;
  getKey: (service: TService, host: string) => string;
  isConfigured: (key: string) => boolean;
}) => {
  const open = ref(false);
  const onlyHttp200 = ref(false);
  const results = ref(null) as Ref<TData | null>;
  const seen = new Set<string>();
  const checked = ref(new Set<string>());

  const discoveredData = computed(() => {
    const data = results.value;
    if (!data) return null;
    const services = data.services
      .filter(
        (service) =>
          (!onlyHttp200.value || service.httpStatus === 200) &&
          !options.isConfigured(options.getKey(service, data.host)),
      )
      .sort((a, b) => (b.firstSeenAtMs ?? 0) - (a.firstSeenAtMs ?? 0));
    return { ...data, services };
  });

  // Keep edits and checkboxes on the original rows, but never submit a hidden row.
  const selectedServices = computed<TService[]>({
    get() {
      const data = discoveredData.value;
      return (
        data?.services.filter((service) =>
          checked.value.has(options.getKey(service, data.host)),
        ) ?? []
      );
    },
    set(services) {
      const host = results.value?.host ?? '';
      checked.value = new Set(
        services.map((service) => options.getKey(service, host)),
      );
    },
  });
  const isAllSelected = computed(
    () =>
      selectedServices.value.length > 0 &&
      selectedServices.value.length === discoveredData.value?.services.length,
  );
  const isSelectionValid = computed(
    () =>
      selectedServices.value.length > 0 &&
      selectedServices.value.every((service) =>
        Boolean(options.getPath(service)?.trim()),
      ),
  );
  const setAllSelected = (value: boolean) => {
    selectedServices.value = value
      ? (discoveredData.value?.services ?? [])
      : [];
  };
  const resetSelection = () => {
    seen.clear();
    checked.value.clear();
    results.value = null;
  };
  const beginResults = (data: TData) => {
    resetSelection();
    results.value = data;
  };
  const addService = (service: TService, empty: () => TData) => {
    const data = (results.value ??= empty());
    const key = options.getKey(service, data.host);
    if (seen.has(key)) return;
    seen.add(key);
    data.services.push(service);
    data.foundServices = data.services.length;
    if (
      options.getPath(service)?.trim() &&
      !options.isConfigured(key) &&
      (!onlyHttp200.value || service.httpStatus === 200)
    ) {
      checked.value.add(key);
    }
  };
  const finishResults = (data: Omit<TData, 'services'>) => {
    if (results.value)
      results.value = {
        ...results.value,
        ...data,
        services: results.value.services,
      };
  };
  const openDialog = () => {
    onlyHttp200.value = false;
    open.value = true;
  };
  const closeDialog = (reset = false) => {
    open.value = false;
    if (reset) resetSelection();
  };

  return {
    open,
    onlyHttp200,
    discoveredData,
    selectedServices,
    isAllSelected,
    isSelectionValid,
    setAllSelected,
    resetSelection,
    beginResults,
    addService,
    finishResults,
    openDialog,
    closeDialog,
  };
};
