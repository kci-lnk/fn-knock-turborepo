use super::*;
use axum::extract::Request;
use http_body_util::BodyExt;
use std::{net::SocketAddr, sync::Arc};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, server::TlsStream};
use tower::ServiceExt;

tokio::task_local! { pub(super) static ROOT: reqwest::Certificate; }

// Exercise the real client against a local TLS listener after validating the
// LAN URL. No test traffic goes to an actual LAN device.
tokio::task_local! { static LAN_PORT: u16; }
pub(super) fn local_test_destination(mut url: url::Url) -> url::Url {
    if url.host_str() == Some("10.10.20.63")
        && LAN_PORT
            .try_with(|port| Some(*port) == url.port())
            .unwrap_or(false)
    {
        url.set_host(Some("127.0.0.1")).unwrap();
    }
    url
}

struct Listener(TcpListener, TlsAcceptor);
impl axum::serve::Listener for Listener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            let (socket, peer) = self.0.accept().await.unwrap();
            if let Ok(stream) = self.1.accept(socket).await {
                return (stream, peer);
            }
        }
    }
    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

pub(super) async fn instance() -> (tempfile::TempDir, AppState) {
    let d = tempfile::tempdir().unwrap();
    let mut settings = {
        let _guard = crate::test_support::EnvGuard::new(&[]);
        crate::settings::Settings::from_env()
    };
    settings.data_dir = d.path().join("data");
    settings.sqlite_path = d.path().join("db.sqlite3");
    settings.gateway_config_dir = d.path().join("gateway");
    settings.go_backend_grpc_addr = "http://127.0.0.1:1".into();
    settings.internal_rpc_token = "knock-test".into();
    settings.request_timeout = Duration::from_millis(100);
    let state = AppState::new(settings).await.unwrap();
    (d, state)
}

async fn api(state: &AppState, method: &str, path: &str, body: Value) -> Value {
    let req = Request::builder()
        .method(method)
        .uri(format!("/api/admin/ssl/{path}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let router: Router<AppState> = super::super::ssl_openapi_routes().into();
    let response = router.with_state(state.clone()).oneshot(req).await.unwrap();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&body).unwrap()
}

pub(super) fn cert(id: &str, domain: &str) -> Value {
    let generated = rcgen::generate_simple_self_signed(vec![domain.into()]).unwrap();
    json!({"id":id,"source":"manual","cert":generated.cert.pem().trim(),"key":generated.signing_key.serialize_pem().trim()})
}

async fn receiver(
    state: &AppState,
    tls: &TlsAcceptor,
) -> (String, String, tokio::task::AbortHandle) {
    let mut config = state.storage.store.get_config().await.unwrap();
    config["run_type"] = json!(3);
    config["subdomain_mode"] =
        json!({"auth_host":"127.0.0.1","public_auth_base_url":"https://127.0.0.1"});
    state.storage.store.save_config(&config).await.unwrap();
    let endpoint = api(
        state,
        "POST",
        "external-bindings",
        json!({"provider":"knock","name":"in","activate_first":false}),
    )
    .await;
    let binding = endpoint["data"]["binding"]["id"].as_str().unwrap();
    let token = endpoint["data"]["token"].as_str().unwrap().to_string();
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "https://{}/__certificates__/{binding}",
        socket.local_addr().unwrap()
    );
    let app = external::public_external_certificate_routes().with_state(state.clone());
    let listener = Listener(socket, tls.clone());
    let handle = state
        .spawn_abortable_background("test-knock-tls", async move {
            axum::serve(listener, app).await.unwrap()
        })
        .unwrap();
    (url, token, handle)
}

#[tokio::test]
async fn https_forwarding_preserves_independent_streams_and_stops_on_removal() {
    let (_a, a) = instance().await;
    let (_b, b) = instance().await;
    let (_c, c) = instance().await;
    let (tls, root) = test_tls("127.0.0.1");
    let first = cert("one", "a.example.com");
    let second = cert("two", "b.example.com");
    let old = cert("old", "a.example.com");
    a.storage
        .store
        .save_config(&json!({"ssl":{"certificates":[first,second]}}))
        .await
        .unwrap();
    b.storage
        .store
        .save_config(&json!({"ssl":{"certificates":[old]}}))
        .await
        .unwrap();

    let (url, token, s1) = receiver(&b, &tls).await;
    let (url_c, token_c, s2) = receiver(&c, &tls).await;
    ROOT.scope(root, async {
        let to_c = json!({"url":url_c,"token":token_c,"name":"C","certificate_ids":["old"]});
        let setup = api(&b, "POST", "knock-targets", to_c).await;
        assert_eq!(setup["success"], true, "{setup}");
        worker::dispatch(&b).await.unwrap();
        let initial = library(&c).await.unwrap();
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0]["cert"], old["cert"]);

        let input = json!({"url":url,"token":token,"name":"B","certificate_ids":["one","two"]});
        let setup = api(&a, "POST", "knock-targets", input).await;
        assert_eq!(setup["success"], true, "{setup}");
        assert!(!setup.to_string().contains(&token));
        assert!(!setup.to_string().contains("PRIVATE KEY"));
        worker::dispatch(&a).await.unwrap();
        let target = targets(&a).await.unwrap().remove(0);
        assert!(target.subscriptions.iter().all(|s| s.result == "stored"));
        let received = library(&b).await.unwrap();
        assert_eq!(received.len(), 2);
        assert_eq!(source(&received, "old").unwrap()["cert"], first["cert"]);
        assert_eq!(
            b.storage.store.get_config().await.unwrap()["ssl"]["active_cert_id"],
            ""
        );
        worker::dispatch(&b).await.unwrap();
        let forwarded = library(&c).await.unwrap();
        assert_eq!(forwarded.len(), 1);
        assert_eq!(forwarded[0]["id"], initial[0]["id"]);
        assert_eq!(forwarded[0]["cert"], first["cert"]);
        let path = json!([
            identity(&a).unwrap(),
            identity(&b).unwrap(),
            identity(&c).unwrap()
        ]);
        assert_eq!(forwarded[0]["knock_path"], path);
        let circular = Credential {
            skip_tls_verify: false,
            url: url.clone(),
            token: token.clone(),
        };
        let packet = Packet::Deploy {
            destination: identity(&b).unwrap(),
            stream: new_id(),
            path: serde_json::from_value(path).unwrap(),
            material: Material {
                cert: "bad".into(),
                key: "bad".into(),
            },
        };
        assert_eq!(request(&circular, &packet).await.unwrap_err(), "conflict");
        let wrong_destination = Packet::Deploy {
            destination: identity(&c).unwrap(),
            stream: new_id(),
            path: vec![identity(&a).unwrap()],
            material: Material {
                cert: "bad".into(),
                key: "bad".into(),
            },
        };
        assert_eq!(
            request(&circular, &wrong_destination).await.unwrap_err(),
            "conflict"
        );
        assert_eq!(library(&b).await.unwrap(), received);

        let retry = format!(
            "knock-targets/{}/push/{}",
            target.id, target.subscriptions[0].stream
        );
        assert_eq!(api(&a, "POST", &retry, Value::Null).await["success"], true);
        worker::dispatch(&a).await.unwrap();
        assert_eq!(
            targets(&a).await.unwrap()[0].subscriptions[0].result,
            "unchanged"
        );
        let binding = url.rsplit('/').next().unwrap();
        let rotated = api(
            &b,
            "POST",
            &format!("external-bindings/{binding}/rotate-token"),
            Value::Null,
        )
        .await;
        let edit = json!({"id":target.id, "url":url, "name":"B","certificate_ids":["one","two"]});
        assert_eq!(
            api(&a, "POST", "knock-targets/test", edit.clone()).await["success"],
            false
        );
        let mut update = edit.clone();
        update["token"] = rotated["data"]["token"].clone();
        assert_eq!(
            api(&a, "POST", "knock-targets", update).await["success"],
            true
        );
        assert_eq!(
            api(&a, "POST", "knock-targets/test", edit.clone()).await["success"],
            true
        );
        assert_eq!(
            targets(&a).await.unwrap()[0].subscriptions[0].stream,
            target.subscriptions[0].stream
        );

        let renewed = cert("one", "a.example.com");
        assert!(activate_ssl_certificate(&a, "two").await.unwrap());
        assert_eq!(
            delete_ssl_certificate(&a, "two").await.unwrap(),
            (true, true)
        );
        assert_eq!(library(&a).await.unwrap().len(), 1);
        let saved = api(
            &a,
            "POST",
            "certificates",
            json!({
                "id":"one","cert":renewed["cert"],"key":renewed["key"],"activate":false
            }),
        )
        .await;
        assert_eq!(saved["success"], true, "{saved}");
        worker::dispatch(&a).await.unwrap();
        worker::dispatch(&b).await.unwrap();
        assert_eq!(library(&c).await.unwrap()[0]["cert"], renewed["cert"]);
        assert_eq!(library(&b).await.unwrap().len(), 2);
        assert_eq!(
            targets(&a).await.unwrap()[0].subscriptions[1].result,
            "missing"
        );

        s1.abort();
        // Removing one subscription must still work while the destination is offline.
        let mut edit = edit;
        edit["certificate_ids"] = json!(["one"]);
        assert_eq!(
            api(&a, "POST", "knock-targets", edit).await["success"],
            true
        );
        assert_eq!(targets(&a).await.unwrap()[0].subscriptions.len(), 1);
        api(&a, "POST", &retry, Value::Null).await;
        worker::dispatch(&a).await.unwrap();
        assert!(targets(&a).await.unwrap()[0].subscriptions[0].retry_at > 0);
        api(
            &a,
            "DELETE",
            &format!("knock-targets/{}", target.id),
            Value::Null,
        )
        .await;
        assert!(targets(&a).await.unwrap().is_empty());
        assert!(!credentials(&a).configured(&target.id));
        assert_eq!(library(&b).await.unwrap().len(), 2);
        assert_eq!(library(&c).await.unwrap()[0]["cert"], renewed["cert"]);
    })
    .await;
    s2.abort();
}

#[test]
fn require_scoped_https_and_bounded_unique_path() {
    let id = new_id();
    let url = format!("https://example.org:9443/__certificates__/{id}");
    assert!(validated_url(&url, false).is_ok());
    for bad in [
        url.replace("https:", "http:"),
        format!("{url}?secret=x"),
        url.replace("example.org", "a:b@example.org"),
        url.replace(&id, "other"),
    ] {
        assert!(validated_url(&bad, false).is_err());
    }
    assert!(!accept_path(&[], &id));
    assert!(!accept_path(&[id.clone(), id.clone()], &new_id()));
    assert!(!accept_path(
        &(0..MAX_HOPS).map(|_| new_id()).collect::<Vec<_>>(),
        &id
    ));
}

#[tokio::test]
async fn clearing_or_deleting_active_certificates_does_not_reimport_the_legacy_mirror() {
    let (_dir, state) = instance().await;
    let mut entry = cert("test", "default.example.com");
    let id = build_ssl_certificate_id(
        entry["cert"].as_str().unwrap(),
        entry["key"].as_str().unwrap(),
    );
    entry["id"] = json!(id);
    for action in ["delete", "acme", "clear"] {
        if action == "acme" {
            entry["source"] = json!("acme");
            entry["source_ref_id"] = json!("app");
        }
        let mut config = state.storage.store.get_config().await.unwrap();
        config["ssl"] = json!({"certificates":[entry],"cert":entry["cert"],"key":entry["key"],"active_cert_id":id});
        state.storage.store.save_config(&config).await.unwrap();
        match action {
            "delete" => assert_eq!(
                delete_ssl_certificate(&state, &id).await.unwrap(),
                (true, true)
            ),
            "acme" => assert_eq!(
                delete_acme_ssl_certificates(&state, Some("app"), None)
                    .await
                    .unwrap(),
                (1, true)
            ),
            _ => clear_ssl_certificate_library(&state).await.unwrap(),
        }
        assert!(library(&state).await.unwrap().is_empty(), "{action}");
        let ssl = state.storage.store.get_config().await.unwrap()["ssl"].clone();
        assert_eq!(ssl["cert"], "");
        assert_eq!(ssl["key"], "");
        assert_eq!(ssl["active_cert_id"], "");
    }
}

fn test_tls(host: &str) -> (TlsAcceptor, reqwest::Certificate) {
    let leaf = rcgen::generate_simple_self_signed(vec![host.into()]).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![leaf.cert.der().clone()],
        rustls::pki_types::PrivatePkcs8KeyDer::from(leaf.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let tls = TlsAcceptor::from(Arc::new(config));
    let root = reqwest::Certificate::from_pem(leaf.cert.pem().as_bytes()).unwrap();
    (tls, root)
}

#[test]
fn skip_verification_is_limited_to_literal_lan_https() {
    let url = |host: &str| format!("https://{host}:54321/__certificates__/{}", new_id());
    for host in ["10.10.20.63", "172.16.0.1", "172.31.255.254", "192.168.0.1"] {
        assert!(validated_url(&url(host), true).is_ok());
    }
    let default_port = url("10.0.0.1").replace(":54321", ":443");
    assert!(validated_url(&default_port, true).is_ok());
    assert!(validated_url(&default_port.replace(":443", ""), true).is_ok());
    for host in [
        "example.com",
        "10.10.20.63.example.com",
        "10.010.020.063",
        "10.1",
        "167772161",
        "0x0a000001",
        "10.0.0.1.",
        "8.8.8.8",
        "172.32.0.1",
        "172.15.0.1",
        "127.0.0.1",
        "169.254.169.254",
        "[::1]",
        "[::ffff:10.1.1.1]",
    ] {
        assert_eq!(validated_url(&url(host), true).unwrap_err(), "lanOnly");
    }
    assert!(validated_url(&url("10.0.0.1").replace("https:", "http:"), true).is_err());
    let legacy: KnockTarget = serde_json::from_value(json!({
        "id":new_id(),"instance":new_id(),"name":"old","url":url("10.0.0.1"),"subscriptions":[]
    }))
    .unwrap();
    assert!(!legacy.skip_tls_verify);
}

#[tokio::test]
async fn lan_skip_verification_applies_to_probe_save_and_delivery_only_when_selected() {
    let (_a, a) = instance().await;
    let (_b, b) = instance().await;
    let (tls, _) = test_tls("auth.example.test");
    let (_, unrelated_root) = test_tls("unrelated.example.test");
    let (url, token, listener) = receiver(&b, &tls).await;
    let port = url::Url::parse(&url).unwrap().port().unwrap();
    let url = url.replace("127.0.0.1", "10.10.20.63");
    let entry = cert("one", "site.example.com");
    a.storage
        .store
        .save_config(&json!({"ssl":{"certificates":[entry]}}))
        .await
        .unwrap();
    LAN_PORT
        .scope(
            port,
            ROOT.scope(unrelated_root, async {
                let mut input =
                    json!({"name":"lan","url":url,"token":token,"certificate_ids":["one"]});
                let check = "knock-targets/test";
                assert_eq!(
                    api(&a, "POST", check, input.clone()).await["message"],
                    "connection"
                );
                input["skip_tls_verify"] = json!(true);
                let mut public = input.clone();
                public["url"] = json!(url.replace("10.10.20.63", "auth.example.test"));
                assert_eq!(api(&a, "POST", check, public).await["message"], "lanOnly");
                let mut bad = input.clone();
                bad["token"] = json!(format!("fnk_cert_{}", "0".repeat(64)));
                assert_eq!(api(&a, "POST", check, bad).await["message"], "credentials");
                assert_eq!(api(&a, "POST", check, input.clone()).await["success"], true);
                assert!(library(&b).await.unwrap().is_empty());
                let saved = api(&a, "POST", "knock-targets", input.clone()).await;
                assert_eq!(saved["data"]["skip_tls_verify"], true);
                assert!(!saved.to_string().contains(&token));
                worker::dispatch(&a).await.unwrap();
                assert_eq!(library(&b).await.unwrap()[0]["cert"], entry["cert"]);
                input["id"] = saved["data"]["id"].clone();
                input["token"] = Value::Null;
                assert_eq!(api(&a, "POST", check, input.clone()).await["success"], true);
                input["skip_tls_verify"] = json!(false);
                assert_eq!(
                    api(&a, "POST", check, input.clone()).await["message"],
                    "connection"
                );
                assert_eq!(
                    api(&a, "POST", "knock-targets", input.clone()).await["success"],
                    true
                );
                worker::dispatch(&a).await.unwrap();
                let strict = targets(&a).await.unwrap().remove(0);
                assert!(!strict.skip_tls_verify);
                assert_eq!(strict.subscriptions[0].result, "connection");
                input["skip_tls_verify"] = json!(true);
                assert_eq!(
                    api(&a, "POST", "knock-targets", input).await["success"],
                    true
                );
                worker::dispatch(&a).await.unwrap();
                assert_eq!(
                    targets(&a).await.unwrap()[0].subscriptions[0].result,
                    "unchanged"
                );
            }),
        )
        .await;
    listener.abort();
}
