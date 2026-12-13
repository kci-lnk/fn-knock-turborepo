use axum::{
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, Request, StatusCode, header, uri::Authority},
    middleware::Next,
    response::Response,
};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::{i18n::Translator, response, state::AppState, time_utils};

type HmacSha256 = Hmac<Sha256>;
const MAX_SIGNED_REQUEST_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct VerifiedInternalRequest;

fn hmac_text(translator: &Translator, key: &str) -> String {
    let translation_key = format!("server.hmac.{key}");
    match key {
        "missingHeaders" => translator.t_with_fallback(
            &translation_key,
            "Missing Required Security Headers (x-timestamp, x-nonce, x-signature)",
        ),
        "invalidTimestampFormat" => {
            translator.t_with_fallback(&translation_key, "Invalid Timestamp Format")
        }
        "invalidNonceLength" => {
            translator.t_with_fallback(&translation_key, "Invalid Nonce Length")
        }
        _ => translator.t(&translation_key),
    }
}

async fn hmac_error(state: &AppState, status: StatusCode, key: &str) -> Response {
    let translator = Translator::new(state.browser_locale.read().await.as_str());
    response::error(status, hmac_text(&translator, key))
}

pub async fn hmac_middleware(
    State(state): State<AppState>,
    req: Request<Body>,
    next: Next,
) -> Response {
    // Some login routes are public. Only a signed assertion from the gateway
    // may associate their events with an existing request.
    if let Some(link) = verified_request_link(state.settings.hmac_secret.trim(), &req) {
        return crate::trace_id::REQUEST_LINK
            .scope(link, check_hmac(state, req, next))
            .await;
    }
    check_hmac(state, req, next).await
}

fn verified_request_link(secret: &str, req: &Request<Body>) -> Option<serde_json::Value> {
    let get = |key: &str| req.headers().get(key)?.to_str().ok();
    let id = get("x-fn-knock-trace-id")?;
    let stamp = get("x-timestamp")?;
    if secret.is_empty()
        || !crate::trace_id::is_valid_trace_id(id)
        || time_utils::now_ms().abs_diff(stamp.parse().ok()?)
            > super::hmac_nonce::TIMESTAMP_WINDOW_MS as u64
    {
        return None;
    }
    let method = req.method().as_str();
    let host = get("x-forwarded-host")?;
    let path = get("x-forwarded-path")?;
    let ip = get("x-real-ip")?;
    let mut proof = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    proof.update(
        ["fn-knock-trace-v1", id, stamp, method, host, path, ip]
            .join("\n")
            .as_bytes(),
    );
    proof
        .verify_slice(&hex::decode(get("x-fn-knock-trace-signature")?).ok()?)
        .ok()?;
    Some(serde_json::json!({"trace_id":id,"host":host,"path":path,"ip":ip,"method":method}))
}

async fn check_hmac(state: AppState, req: Request<Body>, next: Next) -> Response {
    if !requires_hmac(req.uri().path()) {
        return next.run(req).await;
    }

    // Public-host requests are served directly by Rust and are protected by
    // endpoint credentials. The Go gateway rewrites its loopback upstream
    // Host, which selects the internal signed channel. Selecting by Host
    // prevents stripping all three signing headers from downgrading an
    // internal request to an unsigned one.
    if !uses_loopback_authority(req.headers()) {
        return next.run(req).await;
    }

    let secret = state.settings.hmac_secret.trim();
    if secret.is_empty() {
        tracing::error!(path = %req.uri().path(), "HMAC secret is unavailable; rejecting protected request");
        return hmac_error(&state, StatusCode::INTERNAL_SERVER_ERROR, "invalidKey").await;
    }

    let headers = match parse_hmac_headers(req.headers()) {
        Ok(headers) => headers,
        Err((status, key)) => return hmac_error(&state, status, key).await,
    };

    if time_utils::now_ms().abs_diff(headers.timestamp_ms)
        > super::hmac_nonce::TIMESTAMP_WINDOW_MS as u64
    {
        return hmac_error(&state, StatusCode::UNAUTHORIZED, "timestampExpired").await;
    }

    let (parts, body) = req.into_parts();
    let body = match to_bytes(body, MAX_SIGNED_REQUEST_BODY_BYTES).await {
        Ok(body) => body,
        Err(_) => {
            return response::error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Signed request body is too large",
            );
        }
    };
    let message = canonical_request_message(
        parts.method.as_str(),
        parts
            .uri
            .path_and_query()
            .map(|value| value.as_str())
            .unwrap_or_else(|| parts.uri.path()),
        &body,
        &headers.timestamp,
        &headers.nonce,
    );
    let mut mac = match HmacSha256::new_from_slice(secret.as_bytes()) {
        Ok(mac) => mac,
        Err(_) => return hmac_error(&state, StatusCode::INTERNAL_SERVER_ERROR, "invalidKey").await,
    };
    mac.update(message.as_bytes());
    let expected = hex::encode(mac.finalize().into_bytes());
    if expected
        .as_bytes()
        .ct_eq(headers.signature.as_bytes())
        .unwrap_u8()
        != 1
    {
        return hmac_error(&state, StatusCode::UNAUTHORIZED, "invalidSignature").await;
    }

    // The body may have taken time to arrive; do not admit an expired
    // signature just because it was fresh before buffering the body.
    if time_utils::now_ms().abs_diff(headers.timestamp_ms)
        > super::hmac_nonce::TIMESTAMP_WINDOW_MS as u64
    {
        return hmac_error(&state, StatusCode::UNAUTHORIZED, "timestampExpired").await;
    }

    use super::hmac_nonce::Admission;
    match state.hmac_nonces.admit(&headers.nonce) {
        Admission::Accepted => {
            let mut request = Request::from_parts(parts, Body::from(body));
            request.extensions_mut().insert(VerifiedInternalRequest);
            next.run(request).await
        }
        Admission::Replay => hmac_error(&state, StatusCode::UNAUTHORIZED, "nonceReused").await,
        Admission::Unavailable => {
            let mut reply = response::error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Authentication service is temporarily busy",
            );
            reply.headers_mut().insert(
                header::RETRY_AFTER,
                axum::http::HeaderValue::from_static("1"),
            );
            reply
        }
    }
}

fn uses_loopback_authority(headers: &HeaderMap) -> bool {
    let Some(authority) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<Authority>().ok())
    else {
        return false;
    };
    let host = authority.host();
    let ip_host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    host.eq_ignore_ascii_case("localhost")
        || ip_host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

fn canonical_request_message(
    method: &str,
    path_and_query: &str,
    body: &[u8],
    timestamp: &str,
    nonce: &str,
) -> String {
    let body_digest = hex::encode(Sha256::digest(body));
    format!(
        "fn-knock-v1\n{}\n{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        path_and_query,
        body_digest,
        timestamp,
        nonce
    )
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedHmacHeaders {
    timestamp: String,
    timestamp_ms: i64,
    nonce: String,
    signature: String,
}

fn parse_hmac_headers(
    headers: &HeaderMap,
) -> Result<ParsedHmacHeaders, (StatusCode, &'static str)> {
    let Some(timestamp) = header_value(headers, "x-timestamp") else {
        return Err((StatusCode::UNAUTHORIZED, "missingHeaders"));
    };
    let Some(nonce) = header_value(headers, "x-nonce") else {
        return Err((StatusCode::UNAUTHORIZED, "missingHeaders"));
    };
    let Some(signature) = header_value(headers, "x-signature") else {
        return Err((StatusCode::UNAUTHORIZED, "missingHeaders"));
    };
    let Some(timestamp_ms) = parse_js_parse_int_radix_10(&timestamp) else {
        return Err((StatusCode::BAD_REQUEST, "invalidTimestampFormat"));
    };
    if !(8..=128).contains(&nonce.len()) {
        return Err((StatusCode::BAD_REQUEST, "invalidNonceLength"));
    }

    Ok(ParsedHmacHeaders {
        timestamp,
        timestamp_ms,
        nonce,
        signature: signature.to_ascii_lowercase(),
    })
}

fn header_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

use crate::node_compat::parse_i64_prefix_trim_start as parse_js_parse_int_radix_10;

fn requires_hmac(path: &str) -> bool {
    let normalized = normalize_auth_api_path(path);
    if !normalized.starts_with("/api") {
        return false;
    }

    const IGNORED_PATHS: &[&str] = &[
        "/api/auth/challenge",
        "/api/auth/verify",
        "/api/auth/logout",
        "/api/auth/preflight",
        "/api/auth/oidc/bind",
        "/api/auth/oidc/bind/",
        "/api/auth/oidc/client-metadata",
        "/api/internal/system-events",
    ];
    const IGNORED_PATH_PREFIXES: &[&str] = &["/api/auth/oidc/callback/"];

    if IGNORED_PATHS.contains(&normalized.as_str()) {
        return false;
    }
    if IGNORED_PATH_PREFIXES
        .iter()
        .any(|prefix| normalized.starts_with(prefix))
    {
        return false;
    }

    true
}

fn normalize_auth_api_path(path: &str) -> String {
    if path.starts_with("/auth/api") {
        return path["/auth".len()..].to_string();
    }
    if path.starts_with("/__auth__/api") {
        return path["/__auth__".len()..].to_string();
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_signature_binds_method_uri_and_body() {
        let message = canonical_request_message(
            "post",
            "/api/auth/wol/targets/device-1/wake?audit=1",
            b"abc",
            "1700000000000",
            "0011223344556677",
        );
        assert_eq!(
            message,
            concat!(
                "fn-knock-v1\n",
                "POST\n",
                "/api/auth/wol/targets/device-1/wake?audit=1\n",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n",
                "1700000000000\n",
                "0011223344556677"
            )
        );
        assert_ne!(
            message,
            canonical_request_message(
                "get",
                "/api/auth/wol/targets/device-1/wake?audit=1",
                b"abc",
                "1700000000000",
                "0011223344556677",
            )
        );
        assert_ne!(
            message,
            canonical_request_message(
                "post",
                "/api/auth/wol/targets/device-2/wake?audit=1",
                b"abc",
                "1700000000000",
                "0011223344556677",
            )
        );
        assert_ne!(
            message,
            canonical_request_message(
                "post",
                "/api/auth/wol/targets/device-1/wake?audit=1",
                b"changed",
                "1700000000000",
                "0011223344556677",
            )
        );
    }

    #[test]
    fn localizes_hmac_errors() {
        let translator = Translator::new("zh-CN");
        assert_eq!(
            hmac_text(&translator, "missingTimestamp"),
            "缺少 HMAC 时间戳"
        );
        assert_eq!(hmac_text(&translator, "nonceReused"), "HMAC nonce 已被使用");
        assert_eq!(
            hmac_text(&translator, "missingHeaders"),
            "Missing Required Security Headers (x-timestamp, x-nonce, x-signature)"
        );
    }

    #[test]
    fn hmac_header_parse_int_and_statuses_match_node_middleware() {
        assert_eq!(parse_js_parse_int_radix_10("123abc"), Some(123));
        assert_eq!(parse_js_parse_int_radix_10("+123abc"), Some(123));
        assert_eq!(parse_js_parse_int_radix_10("-5ms"), Some(-5));
        assert_eq!(parse_js_parse_int_radix_10("0x10"), Some(0));
        assert_eq!(parse_js_parse_int_radix_10("abc"), None);

        let mut headers = HeaderMap::new();
        headers.insert("x-timestamp", "123abc".parse().unwrap());
        headers.insert("x-nonce", "12345678".parse().unwrap());
        headers.insert("x-signature", "ABCDEF".parse().unwrap());
        assert_eq!(
            parse_hmac_headers(&headers).expect("headers"),
            ParsedHmacHeaders {
                timestamp: "123abc".to_string(),
                timestamp_ms: 123,
                nonce: "12345678".to_string(),
                signature: "abcdef".to_string(),
            }
        );

        headers.remove("x-signature");
        assert_eq!(
            parse_hmac_headers(&headers).expect_err("missing signature"),
            (StatusCode::UNAUTHORIZED, "missingHeaders")
        );

        headers.insert("x-signature", "abcdef".parse().unwrap());
        headers.insert("x-timestamp", "abc".parse().unwrap());
        assert_eq!(
            parse_hmac_headers(&headers).expect_err("invalid timestamp"),
            (StatusCode::BAD_REQUEST, "invalidTimestampFormat")
        );

        headers.insert("x-timestamp", "123".parse().unwrap());
        headers.insert("x-nonce", "1234567".parse().unwrap());
        assert_eq!(
            parse_hmac_headers(&headers).expect_err("short nonce"),
            (StatusCode::BAD_REQUEST, "invalidNonceLength")
        );
    }

    #[test]
    fn event_link_rejects_unsigned_or_changed_metadata() {
        let id = "trc_3f93d40a-89ea-4dbe-a04f-67692778d973";
        let stamp = time_utils::now_ms().to_string();
        let mut req = Request::builder()
            .method("POST")
            .header("x-fn-knock-trace-id", id)
            .header("x-timestamp", &stamp)
            .header("x-forwarded-host", "example.test")
            .header("x-forwarded-path", "/api/auth/logout")
            .header("x-real-ip", "192.0.2.1")
            .body(Body::empty())
            .unwrap();
        assert!(verified_request_link("test-key", &req).is_none());
        let mut mac = HmacSha256::new_from_slice(b"test-key").unwrap();
        mac.update(
            format!(
                "fn-knock-trace-v1\n{id}\n{stamp}\nPOST\nexample.test\n/api/auth/logout\n192.0.2.1"
            )
            .as_bytes(),
        );
        req.headers_mut().insert(
            "x-fn-knock-trace-signature",
            hex::encode(mac.finalize().into_bytes()).parse().unwrap(),
        );
        assert_eq!(
            verified_request_link("test-key", &req).unwrap()["trace_id"],
            id
        );
        req.headers_mut()
            .insert("x-real-ip", "192.0.2.2".parse().unwrap());
        assert!(verified_request_link("test-key", &req).is_none());
    }

    #[test]
    fn internal_signed_channel_is_selected_only_by_loopback_authority() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, "auth.example.com".parse().unwrap());
        assert!(!uses_loopback_authority(&headers));

        headers.insert(header::HOST, "127.0.0.1:7997".parse().unwrap());
        assert!(uses_loopback_authority(&headers));

        headers.insert(header::HOST, "[::1]:7997".parse().unwrap());
        assert!(uses_loopback_authority(&headers));

        headers.insert(header::HOST, "127.0.0.1.example.com".parse().unwrap());
        assert!(!uses_loopback_authority(&headers));
    }

    #[test]
    fn oversized_nonce_is_rejected_before_signature_work() {
        let mut headers = HeaderMap::new();
        headers.insert("x-timestamp", "1700000000000".parse().unwrap());
        headers.insert("x-signature", "invalid".parse().unwrap());
        headers.insert("x-nonce", "x".repeat(129).parse().unwrap());
        assert_eq!(
            parse_hmac_headers(&headers).unwrap_err(),
            (StatusCode::BAD_REQUEST, "invalidNonceLength")
        );
    }

    #[test]
    fn hmac_path_exemptions_match_node_middleware() {
        assert!(!requires_hmac("/api/auth/challenge"));
        assert!(!requires_hmac("/api/auth/verify"));
        assert!(!requires_hmac("/api/auth/logout"));
        assert!(!requires_hmac("/api/auth/preflight"));
        assert!(!requires_hmac("/api/auth/oidc/bind"));
        assert!(!requires_hmac("/api/auth/oidc/bind/"));
        assert!(!requires_hmac("/api/auth/oidc/client-metadata"));
        assert!(!requires_hmac("/api/auth/oidc/callback/provider-1"));
        assert!(!requires_hmac("/api/internal/system-events"));

        assert!(requires_hmac("/api/auth/challenge/"));
        assert!(requires_hmac("/api/auth/verify/"));
        assert!(requires_hmac("/api/auth/logout/"));
        assert!(requires_hmac("/api/auth/preflight/"));
        assert!(requires_hmac("/api/auth/oidc/bind/foo"));
        assert!(requires_hmac("/api/auth/oidc/client-metadata/"));
        assert!(requires_hmac("/api/auth/oidc/callback"));
        assert!(requires_hmac("/api/internal/system-events/"));
        assert!(requires_hmac("/api/auth/oidc/providers"));
        assert!(requires_hmac("/api/auth/oidc/providers/"));
        assert!(requires_hmac("/api/auth/session"));
        assert!(requires_hmac("/api/auth/wol/targets"));
        assert!(requires_hmac("/api/auth/wol/targets/device-1/wake"));
        assert!(requires_hmac("/api/auth/wol/targets/device-1/shutdown"));
        assert!(requires_hmac("/api/admin/config"));
    }

    #[test]
    fn hmac_normalizes_auth_mount_prefixes_like_node() {
        assert!(requires_hmac("/auth/api"));
        assert!(requires_hmac("/__auth__/api"));
        assert!(!requires_hmac("/auth/api/auth/oidc/bind"));
        assert!(!requires_hmac("/auth/api/auth/oidc/client-metadata"));
        assert!(!requires_hmac(
            "/__auth__/api/auth/oidc/callback/provider-1"
        ));
        assert!(requires_hmac("/auth/api/auth/verify/"));
        assert!(requires_hmac("/auth/api/auth/oidc/providers"));
        assert!(requires_hmac("/__auth__/api/auth/session"));
        assert!(requires_hmac("/__auth__/api/auth/wol/targets"));
        assert!(!requires_hmac("/auth"));
        assert!(!requires_hmac("/__auth__/index.html"));
    }
}
