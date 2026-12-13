use serde_json::Value;

pub(crate) const TRACE_ID_PREFIX: &str = "trc_";
pub(crate) const LEGACY_WAF_TRACE_ID_PREFIX: &str = "waf_";
pub(crate) const TRACE_ID_PATTERN: &str =
    r"^(?:trc|waf)_[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$";

pub(crate) fn is_valid_trace_id(value: &str) -> bool {
    let value = value.trim();
    let suffix = value
        .strip_prefix(TRACE_ID_PREFIX)
        .or_else(|| value.strip_prefix(LEGACY_WAF_TRACE_ID_PREFIX));
    suffix.is_some_and(|suffix| {
        suffix.len() == 36
            && suffix.as_bytes().get(14) == Some(&b'4')
            && suffix
                .as_bytes()
                .get(19)
                .is_some_and(|value| matches!(value, b'8' | b'9' | b'a' | b'b'))
            && uuid::Uuid::parse_str(suffix).is_ok_and(|uuid| uuid.to_string() == suffix)
    })
}

pub(crate) fn event_trace_id(event: &Value) -> Option<&str> {
    event
        .get("trace_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| is_valid_trace_id(value))
        .or_else(|| {
            event
                .get("waf_trace_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| is_valid_trace_id(value))
        })
        .or_else(|| {
            event
                .pointer("/payload/trace_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| is_valid_trace_id(value))
        })
        .or_else(|| {
            event
                .pointer("/payload/waf_trace_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| is_valid_trace_id(value))
        })
}

pub(crate) fn record_trace_id(record: &Value) -> Option<&str> {
    record
        .get("trace_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| is_valid_trace_id(value))
        .or_else(|| {
            record
                .pointer("/message_snapshot/trace_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| is_valid_trace_id(value))
        })
        .or_else(|| {
            record
                .pointer("/message_snapshot/metadata/trace_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| is_valid_trace_id(value))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_waf_trace_id_remains_queryable() {
        assert!(is_valid_trace_id(
            "waf_3f93d40a-89ea-4dbe-a04f-67692778d973"
        ));
        assert!(!is_valid_trace_id("trc_not-a-uuid"));
        assert!(!is_valid_trace_id(
            "trc_3F93D40A-89EA-4DBE-A04F-67692778D973"
        ));
        let event = serde_json::json!({
            "payload": { "waf_trace_id": "waf_3f93d40a-89ea-4dbe-a04f-67692778d973" }
        });
        assert_eq!(
            event_trace_id(&event),
            Some("waf_3f93d40a-89ea-4dbe-a04f-67692778d973")
        );
    }
}

// Scoped only by the authenticated RPC bridge or a verified gateway signature.
tokio::task_local! { pub(crate) static REQUEST_LINK: Value; }

pub(crate) fn current_id() -> Option<String> {
    REQUEST_LINK
        .try_with(|link| event_trace_id(link).map(str::to_owned))
        .ok()
        .flatten()
}

fn summary(config: &Value, fields: &Value, at: &str) -> Option<Value> {
    let logging = &config["gateway_logging"];
    if logging["enabled"] != true {
        return None;
    }
    let ip = fields["ip"].as_str()?.parse::<std::net::IpAddr>().ok()?;
    if ip.to_canonical().is_loopback() && logging["record_localhost"] != true {
        return None;
    }
    let mut result = serde_json::json!({"time":at,"client_ip":ip.to_string()});
    if let Some(method) = fields["method"]
        .as_str()
        .filter(|s| s.len() <= 16 && s.bytes().all(|b| b.is_ascii_uppercase()))
    {
        result["method"] = method.into();
    }
    if let Some(host) = fields["host"]
        .as_str()
        .filter(|v| v.len() <= 255 && !v.contains(['@', '/', '?', '#']))
    {
        result["host"] = host.into();
    }
    if let Some(status) = fields["status"]
        .as_u64()
        .filter(|v| (100..=599).contains(v))
    {
        result["status"] = status.into();
    }
    if let Some(path) = fields["path"].as_str() {
        let mut sensitive = false;
        let clean = path
            .split(['?', '#'])
            .next()
            .unwrap_or_default()
            .split('/')
            .map(|part| {
                let redact = sensitive || part.len() > 32 || part.contains(['%', '@', '=']);
                sensitive |= matches!(
                    part.to_ascii_lowercase().as_str(),
                    "token" | "secret" | "password" | "key" | "reset" | "invite" | "callback"
                );
                if redact { "[redacted]" } else { part }
            })
            .collect::<Vec<_>>()
            .join("/");
        result["path"] = clean.chars().take(512).collect::<String>().into();
    }
    Some(result)
}

pub(crate) fn current_summary(state: &crate::state::AppState, at: &str) -> Option<Value> {
    REQUEST_LINK
        .try_with(|link| summary(&state.storage.store.config_snapshot(), link, at))
        .ok()
        .flatten()
}

pub(crate) fn attach_request(state: &crate::state::AppState, event: &mut Value) {
    let at = event["happened_at"].as_str().unwrap_or_default().to_owned();
    let brief = match event["type"].as_str().unwrap_or_default() {
        "FN_EVENT_AUTH_LOGOUT" if event["payload"]["logout_source"] != "user_logout" => return,
        "FN_EVENT_AUTH_LOGIN_SUCCESS"
        | "FN_EVENT_AUTH_LOGIN_FAILURE"
        | "FN_EVENT_AUTH_LOGOUT"
        | "FN_EVENT_AUTH_SESSION_IP_DRIFT"
        | "FN_EVENT_SECURITY_SCANNER_BLOCKED" => {
            let Some(id) = current_id() else { return };
            event["trace_id"] = id.into();
            current_summary(state, &at)
        }
        "FN_EVENT_WAF_BLOCKED"
        | "FN_EVENT_GATEWAY_THROTTLE_BLOCKED"
        | "FN_EVENT_GATEWAY_VISIBILITY_BLOCKED"
            if event_trace_id(event).is_some() =>
        {
            summary(
                &state.storage.store.config_snapshot(),
                &event["payload"],
                &at,
            )
        }
        _ => return,
    };
    if let Some(brief) = brief
        && event["payload"].is_object()
    {
        event["payload"]["request_summary"] = brief;
    }
}

#[cfg(test)]
mod request_tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn summary_respects_config_and_allowlist() {
        let mut input =
            json!({"ip":"192.0.2.1","path":"/token//abc?q=secret","cookie":"secret","status":403});
        assert!(summary(&json!({}), &input, "now").is_none());
        let config = json!({"gateway_logging":{"enabled":true}});
        assert_eq!(
            summary(&config, &input, "now"),
            Some(
                json!({"client_ip":"192.0.2.1","time":"now","path":"/token/[redacted]/[redacted]","status":403})
            )
        );
        input["ip"] = "::1".into();
        assert!(summary(&config, &input, "now").is_none());
    }
}
