use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{node_compat::parse_i64_prefix_trim_start, time_utils};

const DAY_SECONDS: i64 = 24 * 3600;
const MAX_TTL_SECONDS: i64 = 5 * 365 * DAY_SECONDS;
// Renew the browser envelope on long sessions before browser-imposed limits.
const SLIDING_COOKIE_MAX_AGE_SECONDS: i64 = 365 * DAY_SECONDS;
const COOKIE_REFRESH_INTERVAL_MS: i64 = 90 * DAY_SECONDS * 1000;

#[derive(Clone, Copy, Debug)]
pub(crate) struct SessionExpirationSettings {
    pub sliding: bool,
    pub session_idle: i64,
    pub session_max: i64,
    pub remember_me_idle: i64,
    pub remember_me_max: i64,
}

impl SessionExpirationSettings {
    pub fn from_raw(raw: &Value) -> Self {
        let session_idle = duration(raw, "session_idle_ttl_seconds", DAY_SECONDS);
        let remember_me_idle = duration(raw, "remember_me_idle_ttl_seconds", 30 * DAY_SECONDS);
        Self {
            sliding: raw.get("session_expiration_mode").and_then(Value::as_str) != Some("fixed"),
            session_idle,
            session_max: duration(raw, "session_max_ttl_seconds", 7 * DAY_SECONDS)
                .max(session_idle),
            remember_me_idle,
            remember_me_max: duration(raw, "remember_me_max_ttl_seconds", 365 * DAY_SECONDS)
                .max(remember_me_idle),
        }
    }

    pub fn mode(self) -> &'static str {
        if self.sliding { "sliding" } else { "fixed" }
    }

    pub fn durations(self, remember_me: bool) -> (i64, i64) {
        if remember_me {
            (self.remember_me_idle, self.remember_me_max)
        } else {
            (self.session_idle, self.session_max)
        }
    }
}

fn duration(raw: &Value, key: &str, fallback: i64) -> i64 {
    raw.get(key)
        .and_then(|value| match value {
            Value::Number(number) => parse_i64_prefix_trim_start(&number.to_string()),
            Value::String(value) => parse_i64_prefix_trim_start(value),
            _ => None,
        })
        .unwrap_or(fallback)
        .clamp(60, MAX_TTL_SECONDS)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SlidingSessionExpiration {
    pub idle_seconds: i64,
    pub absolute_expires_at: String,
    #[serde(default)]
    pub stream_follows_session: bool,
}

pub(crate) enum SessionRenewal {
    Unchanged,
    Updated {
        deadline_extended: bool,
        refresh_cookie: bool,
    },
    Expired,
}

impl SlidingSessionExpiration {
    pub fn next_expiry_ms(&self, current_expiry_ms: i64, now_ms: i64) -> Option<i64> {
        let absolute_ms = time_utils::parse_iso_ms(&self.absolute_expires_at)?;
        if current_expiry_ms <= now_ms || absolute_ms <= now_ms {
            return None;
        }
        let idle_ms = self.idle_seconds.saturating_mul(1000);
        let next_expiry_ms = now_ms.saturating_add(idle_ms).min(absolute_ms);
        // Short sessions need a proportionally smaller coalescing window.
        let minimum_extension_ms = (idle_ms / 10).min(60_000);
        (next_expiry_ms > current_expiry_ms
            && (next_expiry_ms == absolute_ms
                || next_expiry_ms - current_expiry_ms >= minimum_extension_ms))
            .then_some(next_expiry_ms)
    }

    pub fn cookie_max_age(&self, now_ms: i64) -> Option<i64> {
        let remaining_ms = time_utils::parse_iso_ms(&self.absolute_expires_at)? - now_ms;
        (remaining_ms > 0).then(|| {
            remaining_ms
                .saturating_add(999)
                .div_euclid(1000)
                .min(SLIDING_COOKIE_MAX_AGE_SECONDS)
        })
    }

    pub fn cookie_refresh_due(
        &self,
        login_time: &str,
        last_refresh_ms: Option<i64>,
        now_ms: i64,
    ) -> bool {
        let Some(absolute_ms) = time_utils::parse_iso_ms(&self.absolute_expires_at) else {
            return false;
        };
        let Some(last_issued_ms) = last_refresh_ms.or_else(|| time_utils::parse_iso_ms(login_time))
        else {
            return false;
        };
        absolute_ms > now_ms
            && absolute_ms.saturating_sub(last_issued_ms) > SLIDING_COOKIE_MAX_AGE_SECONDS * 1000
            && now_ms.saturating_sub(last_issued_ms) >= COOKIE_REFRESH_INTERVAL_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sliding_expiration_settings_default_and_keep_independent_durations() {
        let defaults = SessionExpirationSettings::from_raw(&Value::Null);
        assert_eq!(defaults.mode(), "sliding");
        assert_eq!(defaults.durations(false), (DAY_SECONDS, 7 * DAY_SECONDS));
        assert_eq!(
            defaults.durations(true),
            (30 * DAY_SECONDS, 365 * DAY_SECONDS)
        );

        let custom = SessionExpirationSettings::from_raw(&json!({
            "session_expiration_mode": "fixed",
            "session_idle_ttl_seconds": 60,
            "session_max_ttl_seconds": 90,
            "remember_me_idle_ttl_seconds": 240,
            "remember_me_max_ttl_seconds": 120,
        }));
        assert_eq!(custom.mode(), "fixed");
        assert_eq!(custom.durations(false), (60, 90));
        assert_eq!(custom.durations(true), (240, 240));
    }

    #[test]
    fn sliding_expiration_throttles_short_sessions_and_keeps_the_hard_limit() {
        let expiration = SlidingSessionExpiration {
            idle_seconds: 60,
            absolute_expires_at: time_utils::iso_from_ms(90_000),
            stream_follows_session: false,
        };
        assert_eq!(expiration.next_expiry_ms(60_000, 2_000), None);
        assert_eq!(expiration.next_expiry_ms(60_000, 20_000), Some(80_000));
        assert_eq!(expiration.next_expiry_ms(60_000, 40_000), Some(90_000));
        assert_eq!(expiration.next_expiry_ms(60_000, 60_000), None);
        assert_eq!(expiration.next_expiry_ms(90_000, 70_000), None);
        assert_eq!(expiration.next_expiry_ms(90_000, 90_000), None);
        assert_eq!(expiration.cookie_max_age(0), Some(90));
        assert_eq!(expiration.cookie_max_age(90_000), None);
    }

    #[test]
    fn browser_cookie_refresh_has_its_own_schedule_before_the_absolute_deadline() {
        let day_ms = DAY_SECONDS * 1000;
        let expiry = SlidingSessionExpiration {
            idle_seconds: 460 * DAY_SECONDS,
            absolute_expires_at: time_utils::iso_from_ms(460 * day_ms),
            stream_follows_session: false,
        };
        let login_time = time_utils::iso_from_ms(0);
        assert_eq!(expiry.next_expiry_ms(460 * day_ms, 90 * day_ms), None);
        assert!(!expiry.cookie_refresh_due(&login_time, None, 89 * day_ms));
        assert!(expiry.cookie_refresh_due(&login_time, None, 90 * day_ms));
        assert!(expiry.cookie_refresh_due(&login_time, Some(90 * day_ms), 180 * day_ms));
        assert!(!expiry.cookie_refresh_due(&login_time, Some(180 * day_ms), 270 * day_ms));
        assert!(!expiry.cookie_refresh_due(&login_time, None, 460 * day_ms));
    }
}
