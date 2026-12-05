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
import {
  initialSessionExpirationForm,
  useSessionExpirationForm,
  type SessionExpirationForm,
} from "./useSessionExpirationForm";

type SessionSettingsForm = SessionExpirationForm & {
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
    ...initialSessionExpirationForm(),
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
  const showValidationError = (
    descriptionKey: string,
    titleKey = "admin.sessionSettings.invalidSettings",
  ) => {
    toast.error(t(titleKey), {
      description: t(descriptionKey),
    });
  };
  const expiration = useSessionExpirationForm(form, showValidationError);
  const customGrantTtlSeconds = computed(() =>
    toDurationSeconds(form.customGrant),
  );
  const sessionIpMobilityWindowSeconds = computed(() =>
    toDurationSeconds(form.sessionIpMobilityWindow),
  );

  const isDirty = computed(() => {
    const stored = settings.value;
    if (!stored) return false;

    if (section === "expiration") return expiration.isDirty(stored);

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
    expiration.applyFromSettings(data);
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
      section === "expiration" ? expiration.update() : accessUpdate();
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
    rememberMeTtlSeconds: expiration.rememberMeTtlSeconds,
    resetForm,
    saveSettings,
    sessionIpMobilitySummary,
    sessionIpMobilityWindowSeconds,
    sessionTtlSeconds: expiration.sessionTtlSeconds,
    slidingDurationError: expiration.slidingDurationError,
    slidingSeconds: expiration.slidingSeconds,
    showLoadingSkeleton,
  };
}

export type SessionSettingsController = ReturnType<
  typeof useSessionSettingsController
>;
