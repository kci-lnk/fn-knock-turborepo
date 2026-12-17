//! Native Knock certificate forwarding. The sender never accepts PEM from the
//! management UI. It reads the committed library version immediately before use.
use super::*;
use crate::infra::credentials::CredentialStore;
use serde::Serialize;
use std::{sync::Mutex, time::Duration};
use utoipa::ToSchema;

mod admin;
#[cfg(test)]
mod tests;
mod worker;
pub(super) use admin::routes;
pub(crate) use worker::start;

const TARGETS: &str = "fn_knock:ssl:knock_targets";
const MAX_HOPS: usize = 16;
pub(super) const PROTOCOL: &str = "knock-ssl-v1";

#[derive(Serialize, Deserialize)]
#[serde(tag = "knock", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Packet {
    Probe,
    Deploy {
        destination: String,
        stream: String,
        path: Vec<String>,
        material: Material,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) struct Material {
    pub cert: String,
    pub key: String,
}

#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub(crate) struct KnockTarget {
    id: String,
    name: String,
    url: String,
    instance: String,
    #[serde(default)]
    skip_tls_verify: bool,
    subscriptions: Vec<KnockSubscription>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct KnockSubscription {
    stream: String,
    source_id: String,
    result: String,
    updated_at: String,
    version: String,
    attempts: u32,
    retry_at: i64,
}

impl KnockSubscription {
    fn new(source_id: String) -> Self {
        Self {
            stream: new_id(),
            source_id,
            result: "pending".into(),
            updated_at: String::new(),
            version: String::new(),
            attempts: 0,
            retry_at: 0,
        }
    }

    fn enqueue(&mut self) {
        // Distinguish a new request from one already in flight, even if
        // both have the same stream and have not yet received a reply.
        self.updated_at = time_utils::now_iso();
        self.result = "pending".into();
        self.attempts = 0;
        self.retry_at = 0;
    }
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct KnockInput {
    id: Option<String>,
    name: String,
    url: String,
    #[serde(default)]
    skip_tls_verify: bool,
    #[schema(write_only)]
    token: Option<String>,
    certificate_ids: Vec<String>,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Credential {
    // Supplied by the target for each request, never read from the token file.
    #[serde(skip)]
    skip_tls_verify: bool,
    url: String,
    token: String,
}

fn credentials(state: &AppState) -> CredentialStore {
    CredentialStore::with_directory(state.settings.data_dir.join("knock-ssl"), "knock-ssl")
}

pub(crate) fn clear_credentials(state: &AppState) -> Result<(), String> {
    credentials(state).clear_all()
}

fn new_id() -> String {
    Uuid::new_v4().simple().to_string()
}

pub(super) fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

// Installation identity lives outside portable configuration and survives restarts.
pub(super) fn identity(state: &AppState) -> Result<String, String> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().map_err(|_| "identity unavailable")?;
    let store = CredentialStore::with_directory(
        state.settings.data_dir.join("knock-identity"),
        "knock-identity",
    );
    if let Some(id) = store.read("instance")? {
        return valid_id(&id)
            .then_some(id)
            .ok_or_else(|| "Invalid instance ID".into());
    }
    let id = new_id();
    store.write("instance", &id)?;
    Ok(id)
}

pub(super) fn accept_path(path: &[String], local: &str) -> bool {
    let mut seen = BTreeSet::new();
    !path.is_empty()
        && path.len() < MAX_HOPS
        && path
            .iter()
            .all(|id| valid_id(id) && id != local && seen.insert(id))
}

async fn targets(state: &AppState) -> anyhow::Result<Vec<KnockTarget>> {
    Ok(state
        .storage
        .store
        .get_json_value(TARGETS)
        .await?
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default())
}

async fn persist(state: &AppState, items: &[KnockTarget]) -> anyhow::Result<()> {
    state
        .storage
        .store
        .set_json_value(TARGETS, &serde_json::to_value(items)?)
        .await?;
    Ok(())
}

async fn library(state: &AppState) -> anyhow::Result<Vec<Value>> {
    let config = state.storage.store.get_config().await?;
    let mut ssl = normalize_ssl_config(config.get("ssl"));
    Ok(ssl["certificates"]
        .as_array_mut()
        .map(std::mem::take)
        .unwrap_or_default())
}

fn source<'a>(library: &'a [Value], id: &str) -> Option<&'a Value> {
    library.iter().find(|c| c["id"] == id).or_else(|| {
        library.iter().find(|c| {
            c["push_refs"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(|reference| reference == id))
        })
    })
}

fn validated_url(raw: &str, skip_tls_verify: bool) -> Result<url::Url, &'static str> {
    let url = url::Url::parse(raw.trim()).map_err(|_| "invalidUrl")?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url
            .path()
            .strip_prefix("/__certificates__/")
            .is_some_and(valid_id)
    {
        return Err("invalidUrl");
    }
    // Never grant this exception to a hostname, even if DNS currently
    // resolves it to an internal address. Only literal RFC1918 IPv4 is allowed.
    if skip_tls_verify {
        // URL parsers expand short, octal and hex addresses. The destination
        // must be exactly the IPv4 address the administrator entered.
        let literal = raw.trim().split_once("://").and_then(|(_, rest)| {
            rest.split([':', '/'])
                .next()?
                .parse::<std::net::Ipv4Addr>()
                .ok()
        });
        if !matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_private() && literal == Some(ip))
        {
            return Err("lanOnly");
        }
    }
    Ok(url)
}

fn secret(state: &AppState, target: &KnockTarget) -> Result<Credential, &'static str> {
    let value = credentials(state)
        .read(&target.id)
        .ok()
        .flatten()
        .ok_or("credentials")?;
    let mut saved: Credential = serde_json::from_str(&value).map_err(|_| "credentials")?;
    if saved.url != target.url {
        return Err("credentials");
    }
    saved.skip_tls_verify = target.skip_tls_verify;
    Ok(saved)
}

// Never forward a bearer token or private key across redirects. Remote response
// bodies and reqwest errors must not be copied into audit data or returned to UI.
async fn request(auth: &Credential, packet: &Packet) -> Result<Value, &'static str> {
    let url = validated_url(&auth.url, auth.skip_tls_verify)?;
    let builder = reqwest::Client::builder();
    #[cfg(test)]
    let builder = if let Ok(root) = tests::ROOT.try_with(Clone::clone) {
        builder.tls_certs_merge([root]).no_proxy()
    } else {
        builder
    };
    let builder = if auth.skip_tls_verify {
        builder.no_proxy().tls_danger_accept_invalid_certs(true)
    } else {
        builder
    };
    let client = builder
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "connection")?;
    #[cfg(test)]
    let url = tests::local_test_destination(url);
    let response = client
        .put(url)
        .bearer_auth(&auth.token)
        .json(packet)
        .send()
        .await
        .map_err(|_| {
            if auth.skip_tls_verify {
                "lanConnection"
            } else {
                "connection"
            }
        })?;
    if !response.status().is_success() {
        return Err(match response.status().as_u16() {
            401 | 403 => "credentials",
            409 => "conflict",
            400 | 404 | 405 | 422 => "incompatible",
            413 => "tooLarge",
            _ => "remote",
        });
    }
    let mut reply: Value = crate::http_body::read_response_json_limited(response, 65536)
        .await
        .map_err(|_| "incompatible")?;
    if reply["success"] != true {
        return Err("incompatible");
    }
    Ok(reply["data"].take())
}

async fn probe(auth: &Credential, local: &str) -> Result<String, &'static str> {
    let data = request(auth, &Packet::Probe).await?;
    let peer = data["instance"]
        .as_str()
        .filter(|id| valid_id(id))
        .ok_or("incompatible")?;
    if data["protocol"] != PROTOCOL {
        return Err("incompatible");
    }
    if peer == local {
        return Err("cycle");
    }
    Ok(peer.to_owned())
}
