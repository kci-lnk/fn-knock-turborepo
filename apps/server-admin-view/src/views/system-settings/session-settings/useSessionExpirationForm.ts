import { computed } from "vue";
import type { AuthCredentialSettings } from "../../../types";
import {
  splitDuration,
  toDurationSeconds,
  type SessionDurationField,
} from "./sessionDurationModel";

const slidingDefaults = {
  session_idle_ttl_seconds: 86_400,
  session_max_ttl_seconds: 604_800,
  remember_me_idle_ttl_seconds: 2_592_000,
  remember_me_max_ttl_seconds: 31_536_000,
};
type SlidingField = keyof typeof slidingDefaults;
const slidingFields = Object.keys(slidingDefaults) as SlidingField[];
const maxTtlSeconds = 5 * 365 * 86_400;

export type SessionExpirationForm = {
  expirationMode: "sliding" | "fixed";
  session: SessionDurationField;
  rememberMe: SessionDurationField;
  sliding: Record<SlidingField, SessionDurationField>;
};

export function initialSessionExpirationForm(): SessionExpirationForm {
  return {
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
  };
}

export function useSessionExpirationForm(
  form: SessionExpirationForm,
  reportValidationError: (descriptionKey: string, titleKey?: string) => void,
) {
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

  const isDirty = (stored: AuthCredentialSettings) => {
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
  };

  const applyFromSettings = (data: AuthCredentialSettings) => {
    form.expirationMode =
      data.session_expiration_mode === "fixed" ? "fixed" : "sliding";
    for (const key of slidingFields) {
      form.sliding[key] = splitDuration(data[key] ?? slidingDefaults[key]);
    }
    Object.assign(form.session, splitDuration(data.session_ttl_seconds));
    Object.assign(form.rememberMe, splitDuration(data.remember_me_ttl_seconds));
  };

  const update = () => {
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
        reportValidationError(durationError);
        return;
      }
    } else if (nextSessionTtl < 60 || nextRememberMeTtl < 60) {
      reportValidationError(
        "admin.sessionSettings.sessionTooShortDescription",
        "admin.sessionSettings.tooShort",
      );
      return;
    }
    if (!sliding && nextRememberMeTtl < nextSessionTtl) {
      reportValidationError("admin.sessionSettings.rememberMeShorterDescription");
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

  return {
    applyFromSettings,
    isDirty,
    rememberMeTtlSeconds,
    sessionTtlSeconds,
    slidingDurationError,
    slidingSeconds,
    update,
  };
}
