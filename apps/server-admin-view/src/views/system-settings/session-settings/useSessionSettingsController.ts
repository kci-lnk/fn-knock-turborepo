import { computed, onMounted, reactive, ref } from "vue";
import { useI18n } from "vue-i18n";
import { ConfigAPI } from "@/lib/api/config";
import type {
  AuthCredentialSettings,
  PostLoginIpGrantMode,
} from "../../../types";
import { useConfigStore } from "../../../store/config";
import {
  extractErrorMessage,
  useAsyncAction,
} from "@admin-shared/composables/useAsyncAction";
import { useDelayedLoading } from "@admin-shared/composables/useDelayedLoading";
import { toast } from "@admin-shared/utils/toast";
import {
  durationUnits,
  ipGrantDurationUnits,
  mobilityWindowDurationUnits,
  splitDuration,
  toDurationSeconds,
  type SessionDurationField,
} from "./sessionDurationModel";
import { useSessionCookieScope } from "./useSessionCookieScope";

const slidingDefaults = {
  session_idle_ttl_seconds: 86_400,
  session_max_ttl_seconds: 604_800,
  remember_me_idle_ttl_seconds: 2_592_000,
  remember_me_max_ttl_seconds: 31_536_000,
};
type SlidingField = keyof typeof slidingDefaults;
const slidingFields = Object.keys(slidingDefaults) as SlidingField[];
const maxTtlSeconds = 5 * 365 * 86_400;

type SessionSettingsForm = {
  expirationMode: "sliding" | "fixed";
  session: SessionDurationField;
  rememberMe: SessionDurationField;
  sliding: Record<SlidingField, SessionDurationField>;
  postLoginIpGrantMode: PostLoginIpGrantMode;
  customGrant: SessionDurationField;
  sessionIpMobilityEnabled: boolean;
  sessionIpMobilityWindow: SessionDurationField;
};

export function useSessionSettingsController(section: "access" | "expiration") {
  const configStore = useConfigStore();
  const { t } = useI18n();
  const settings = ref<AuthCredentialSettings | null>(null);
  const loadError = ref("");
  const hasSettings = computed(() => settings.value !== null);
  const expirationSummary = computed(() =>
    settings.value
      ? t(
          `admin.sessionSettings.expirationModes.${settings.value.session_expiration_mode ?? "sliding"}`,
        )
      : "",
  );
  const form = reactive<SessionSettingsForm>({
    expirationMode: "sliding",
    session: { value: 24, unit: "hour" },
    rememberMe: { value: 1, unit: "year" },
    sliding: {
      session_idle_ttl_seconds: splitDuration(
        slidingDefaults.session_idle_ttl_seconds,
      ),
      session_max_ttl_seconds: splitDuration(
        slidingDefaults.session_max_ttl_seconds,
      ),
      remember_me_idle_ttl_seconds: splitDuration(
        slidingDefaults.remember_me_idle_ttl_seconds,
      ),
      remember_me_max_ttl_seconds: splitDuration(
        slidingDefaults.remember_me_max_ttl_seconds,
      ),
    },
    postLoginIpGrantMode: "follow_session",
    customGrant: { value: 1, unit: "hour" },
    sessionIpMobilityEnabled: false,
    sessionIpMobilityWindow: { value: 20, unit: "minute" },
  });

  const postLoginIpGrantModeOptions = computed(() => [
    {
      value: "follow_session" as const,
      title: t("admin.sessionSettings.grantModes.followSession.title"),
      description: t(
        "admin.sessionSettings.grantModes.followSession.description",
      ),
    },
    {
      value: "disabled" as const,
      title: t("admin.sessionSettings.grantModes.disabled.title"),
      description: t("admin.sessionSettings.grantModes.disabled.description"),
    },
    {
      value: "custom" as const,
      title: t("admin.sessionSettings.grantModes.custom.title"),
      description: t("admin.sessionSettings.grantModes.custom.description"),
    },
  ]);

  const { isPending: isLoading, run: runLoadSettings } = useAsyncAction({
    onError: (error) => {
      loadError.value = extractErrorMessage(
        error,
        t("admin.sessionSettings.loadDescription"),
      );
    },
  });
  const showLoadingSkeleton = useDelayedLoading(isLoading);
  const { isPending: isSaving, run: runSaveSettings } = useAsyncAction({
    onError: (error) => {
      toast.error(t("admin.sessionSettings.saveFailed"), {
        description: extractErrorMessage(
          error,
          t("admin.sessionSettings.saveDescription"),
        ),
      });
    },
  });

  const formatDuration = (seconds: number, units = durationUnits): string => {
    const normalized = splitDuration(seconds, units);
    const label =
      units.find((item) => item.value === normalized.unit)?.labelKey || "";
    const unitLabel = label ? t(label) : normalized.unit;
    return `${normalized.value} ${unitLabel}`;
  };

  const cookieScope = useSessionCookieScope();
  const sessionTtlSeconds = computed(() => toDurationSeconds(form.session));
  const rememberMeTtlSeconds = computed(() =>
    toDurationSeconds(form.rememberMe),
  );
  const slidingSeconds = computed(() => ({
    session_idle_ttl_seconds: toDurationSeconds(
      form.sliding.session_idle_ttl_seconds,
    ),
    session_max_ttl_seconds: toDurationSeconds(
      form.sliding.session_max_ttl_seconds,
    ),
    remember_me_idle_ttl_seconds: toDurationSeconds(
      form.sliding.remember_me_idle_ttl_seconds,
    ),
    remember_me_max_ttl_seconds: toDurationSeconds(
      form.sliding.remember_me_max_ttl_seconds,
    ),
  }));
  const slidingDurationError = (idle: SlidingField, max: SlidingField) => {
    const idleSeconds = slidingSeconds.value[idle];
    const maxSeconds = slidingSeconds.value[max];
    if (
      idleSeconds < 60 ||
      maxSeconds < 60 ||
      idleSeconds > maxTtlSeconds ||
      maxSeconds > maxTtlSeconds
    ) {
      return "admin.sessionSettings.slidingDurationRange";
    }
    return maxSeconds < idleSeconds
      ? "admin.sessionSettings.slidingMaxTooShort"
      : "";
  };
  const customGrantTtlSeconds = computed(() =>
    toDurationSeconds(form.customGrant),
  );
  const sessionIpMobilityWindowSeconds = computed(() =>
    toDurationSeconds(form.sessionIpMobilityWindow),
  );

  const isDirty = computed(() => {
    const stored = settings.value;
    if (!stored) return false;

    if (section === "expiration") {
      return (
        (stored.session_expiration_mode ?? "sliding") !== form.expirationMode ||
        (form.expirationMode === "sliding"
          ? slidingFields.some(
              (key) =>
                (stored[key] ?? slidingDefaults[key]) !==
                slidingSeconds.value[key],
            )
          : stored.session_ttl_seconds !== sessionTtlSeconds.value ||
            stored.remember_me_ttl_seconds !== rememberMeTtlSeconds.value)
      );
    }

    const storedGrantTtl = stored.post_login_ip_grant_ttl_seconds ?? 3_600;
    const shouldCompareCustomGrantTtl =
      stored.post_login_ip_grant_mode === "custom" ||
      form.postLoginIpGrantMode === "custom";
    return (
      stored.post_login_ip_grant_mode !== form.postLoginIpGrantMode ||
      stored.session_ip_mobility_enabled !== form.sessionIpMobilityEnabled ||
      stored.session_ip_mobility_window_seconds !==
        sessionIpMobilityWindowSeconds.value ||
      (shouldCompareCustomGrantTtl &&
        storedGrantTtl !== customGrantTtlSeconds.value)
    );
  });

  const grantModeSummary = computed(() => {
    switch (form.postLoginIpGrantMode) {
      case "follow_session":
        return t("admin.sessionSettings.grantSummary.followSession");
      case "disabled":
        return t("admin.sessionSettings.grantSummary.disabled");
      case "custom":
        return t("admin.sessionSettings.grantSummary.custom", {
          duration: formatDuration(
            customGrantTtlSeconds.value,
            ipGrantDurationUnits,
          ),
        });
      default:
        return "";
    }
  });

  const sessionIpMobilitySummary = computed(() => {
    if (!form.sessionIpMobilityEnabled) {
      return t("admin.sessionSettings.mobilitySummary.disabled");
    }
    return t("admin.sessionSettings.mobilitySummary.enabled", {
      duration: formatDuration(
        sessionIpMobilityWindowSeconds.value,
        mobilityWindowDurationUnits,
      ),
    });
  });

  const applyFromSettings = (data: AuthCredentialSettings) => {
    settings.value = data;
    form.expirationMode =
      data.session_expiration_mode === "fixed" ? "fixed" : "sliding";
    for (const key of slidingFields) {
      form.sliding[key] = splitDuration(data[key] ?? slidingDefaults[key]);
    }
    Object.assign(form.session, splitDuration(data.session_ttl_seconds));
    Object.assign(form.rememberMe, splitDuration(data.remember_me_ttl_seconds));
    form.postLoginIpGrantMode = data.post_login_ip_grant_mode;
    Object.assign(
      form.customGrant,
      splitDuration(
        data.post_login_ip_grant_ttl_seconds ?? 3_600,
        ipGrantDurationUnits,
      ),
    );
    form.sessionIpMobilityEnabled = data.session_ip_mobility_enabled === true;
    Object.assign(
      form.sessionIpMobilityWindow,
      splitDuration(
        data.session_ip_mobility_window_seconds ?? 20 * 60,
        mobilityWindowDurationUnits,
      ),
    );
  };

  const fetchSettings = async () => {
    await runLoadSettings(async () => {
      loadError.value = "";
      applyFromSettings(await ConfigAPI.getAuthCredentialSettings());
    });
  };
  const resetForm = () => {
    if (settings.value) applyFromSettings(settings.value);
  };

  const showValidationError = (descriptionKey: string) => {
    toast.error(t("admin.sessionSettings.invalidSettings"), {
      description: t(descriptionKey),
    });
  };

  const expirationUpdate = () => {
    const nextSessionTtl = sessionTtlSeconds.value;
    const nextRememberMeTtl = rememberMeTtlSeconds.value;

    const sliding = form.expirationMode === "sliding";
    if (sliding) {
      const durationError =
        slidingDurationError(
          "session_idle_ttl_seconds",
          "session_max_ttl_seconds",
        ) ||
        slidingDurationError(
          "remember_me_idle_ttl_seconds",
          "remember_me_max_ttl_seconds",
        );
      if (durationError) {
        showValidationError(durationError);
        return;
      }
    } else if (nextSessionTtl < 60 || nextRememberMeTtl < 60) {
      toast.error(t("admin.sessionSettings.tooShort"), {
        description: t("admin.sessionSettings.sessionTooShortDescription"),
      });
      return;
    }
    if (!sliding && nextRememberMeTtl < nextSessionTtl) {
      showValidationError("admin.sessionSettings.rememberMeShorterDescription");
      return;
    }

    return {
      session_expiration_mode: form.expirationMode,
      ...(sliding
        ? slidingSeconds.value
        : {
            session_ttl_seconds: nextSessionTtl,
            remember_me_ttl_seconds: nextRememberMeTtl,
          }),
    };
  };

  const accessUpdate = () => {
    const nextCustomGrantTtl = customGrantTtlSeconds.value;
    const nextMobilityWindowSeconds = sessionIpMobilityWindowSeconds.value;
    if (form.postLoginIpGrantMode === "custom" && nextCustomGrantTtl < 60) {
      showValidationError(
        "admin.sessionSettings.customGrantTooShortDescription",
      );
      return;
    }
    if (
      form.sessionIpMobilityEnabled &&
      (nextMobilityWindowSeconds < 60 || nextMobilityWindowSeconds > 24 * 3_600)
    ) {
      showValidationError(
        "admin.sessionSettings.mobilityWindowInvalidDescription",
      );
      return;
    }
    return {
      post_login_ip_grant_mode: form.postLoginIpGrantMode,
      post_login_ip_grant_ttl_seconds:
        form.postLoginIpGrantMode === "custom" ? nextCustomGrantTtl : null,
      session_ip_mobility_enabled: form.sessionIpMobilityEnabled,
      session_ip_mobility_window_seconds: nextMobilityWindowSeconds,
    };
  };

  const saveSettings = async () => {
    const update =
      section === "expiration" ? expirationUpdate() : accessUpdate();
    if (!update) return;
    await runSaveSettings(
      () => ConfigAPI.updateAuthCredentialSettings(update),
      {
        onSuccess: async (data) => {
          applyFromSettings(data);
          await configStore.loadConfig();
          toast.success(t("admin.sessionSettings.updated"));
        },
      },
    );
  };

  onMounted(() => {
    void fetchSettings();
  });

  return {
    ...cookieScope,
    customGrantTtlSeconds,
    durationUnits,
    expirationSummary,
    form,
    formatDuration,
    grantModeSummary,
    hasSettings,
    ipGrantDurationUnits,
    isDirty,
    isLoading,
    isSaving,
    loadError,
    mobilityWindowDurationUnits,
    postLoginIpGrantModeOptions,
    rememberMeTtlSeconds,
    resetForm,
    saveSettings,
    sessionIpMobilitySummary,
    sessionIpMobilityWindowSeconds,
    sessionTtlSeconds,
    slidingDurationError,
    slidingSeconds,
    showLoadingSkeleton,
  };
}

export type SessionSettingsController = ReturnType<
  typeof useSessionSettingsController
>;
