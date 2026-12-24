//! Terminal authorization uses the observed network peer, never portal navigation hints.
use crate::{net_utils::is_excluded_local_interface, runtime_profile, state::AppState};
use axum::http::request::Parts;
use ipnet::IpNet;
use serde::Deserialize;
use std::{
    net::IpAddr,
    path::Path,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(Deserialize)]
struct Route {
    #[serde(default)]
    dev: String,
    #[serde(default)]
    dst: String,
    gateway: Option<IpAddr>,
    // iproute2 can describe an indirect route without a "gateway" field.
    via: Option<serde_json::Value>,
    nhid: Option<u32>,
    encap: Option<serde_json::Value>,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default, rename = "type")]
    kind: String,
    nexthops: Option<serde_json::Value>,
}

#[derive(Default)]
pub(super) struct NetworkCache(Mutex<Option<(Instant, IpAddr, bool)>>);

impl NetworkCache {
    async fn permits(&self, ip: IpAddr, refresh: bool) -> bool {
        let mut cached = self.0.lock().await;
        if !refresh
            && let Some((when, peer, allowed)) = *cached
            && peer == ip
            && when.elapsed() < Duration::from_secs(1)
        {
            return allowed;
        }
        let allowed = tokio::time::timeout(Duration::from_secs(2), direct_route(ip))
            .await
            .ok()
            .flatten()
            .unwrap_or(false);
        *cached = Some((Instant::now(), ip, allowed));
        allowed
    }
}

fn eligible(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_private(),
        IpAddr::V6(v) => v.is_unique_local() || (v.segments()[0] & 0xe000 == 0x2000),
    }
}

fn via_lan(peer: IpAddr, selected: &Route, routes: &[Route]) -> bool {
    let usable = |route: &Route| {
        (route.kind.is_empty() || route.kind == "unicast")
            && route.gateway.is_none()
            && route.via.is_none()
            && route.nhid.is_none()
            && route.encap.is_none()
            && route.nexthops.is_none()
            && !route
                .flags
                .iter()
                .any(|flag| matches!(flag.as_str(), "linkdown" | "dead"))
    };
    if !eligible(peer)
        || !usable(selected)
        || selected.dev.is_empty()
        || is_excluded_local_interface(&selected.dev)
        || routes.iter().any(|route| {
            route.gateway == Some(peer)
                || route
                    .nexthops
                    .as_ref()
                    .and_then(|hops| hops.as_array())
                    .is_some_and(|hops| {
                        hops.iter().any(|hop| {
                            hop["gateway"].as_str().and_then(|s| s.parse().ok()) == Some(peer)
                        })
                    })
        })
    {
        return false;
    }
    routes.iter().any(|route| {
        let Ok(net) = route.dst.parse::<IpNet>() else {
            return false;
        };
        route.dev == selected.dev
            && usable(route)
            && net.contains(&peer)
            && match net {
                IpNet::V4(_) => {
                    route.scope == "link" && route.protocol == "kernel" && net.prefix_len() >= 8
                }
                IpNet::V6(_) => {
                    matches!(route.protocol.as_str(), "kernel" | "ra") && net.prefix_len() >= 16
                }
            }
    })
}

// Physical NICs and their VLAN/bridge/bond uppers have a device-backed lower link.
// Container bridges, tun devices and other purely virtual links do not.
fn has_uplink(name: &str, depth: u8) -> bool {
    if depth == 0
        || name.is_empty()
        || name.contains('/')
        || name.starts_with('.')
        || is_excluded_local_interface(name)
    {
        return false;
    }
    let path = Path::new("/sys/class/net").join(name);
    if !std::fs::read_to_string(path.join("operstate")).is_ok_and(|s| s.trim() == "up") {
        return false;
    }
    if path.join("device").exists() {
        return true;
    }
    let supported = path.join("bridge").exists()
        || path.join("bonding").exists()
        || Path::new("/proc/net/vlan").join(name).exists();
    supported
        && std::fs::read_dir(path).is_ok_and(|links| {
            links.flatten().any(|link| {
                link.file_name()
                    .to_str()
                    .and_then(|n| n.strip_prefix("lower_"))
                    .is_some_and(|lower| has_uplink(lower, depth - 1))
            })
        })
}

async fn routes(family: &str, args: &[&str]) -> Option<Vec<Route>> {
    let output = tokio::process::Command::new("/usr/sbin/ip")
        .args(["-j", family, "route"])
        .args(args)
        .kill_on_drop(true)
        .output()
        .await
        .ok()?;
    if !output.status.success() {
        return None;
    }
    serde_json::from_slice(&output.stdout).ok()
}

async fn direct_route(peer: IpAddr) -> Option<bool> {
    let family = if peer.is_ipv4() { "-4" } else { "-6" };
    let address = peer.to_string();
    let query = ["get", address.as_str()];
    let (selected, table) = tokio::join!(routes(family, &query), routes(family, &["show"]));
    let selected = selected?;
    let [route] = selected.as_slice() else {
        return None;
    };
    if !via_lan(peer, route, &table?) {
        return Some(false);
    }
    let dev = route.dev.clone();
    tokio::task::spawn_blocking(move || has_uplink(&dev, 6))
        .await
        .ok()
}

#[derive(Clone, Copy)]
pub(super) struct TrustedCgi;

#[derive(Clone, Copy, Debug)]
pub(super) enum Origin {
    Unsupported,
    Unknown,
    Peer(IpAddr),
    #[cfg(test)]
    LocalTest,
}

impl Origin {
    pub(super) fn observed(state: &AppState, parts: &Parts) -> Self {
        if !matches!(
            runtime_profile::deployment_target(state).as_str(),
            "fpk" | "fpk-lite"
        ) {
            return Self::Unsupported;
        }
        if parts.extensions.get::<TrustedCgi>().is_none() {
            return Self::Unknown;
        }
        let mut values = parts.headers.get_all("x-real-ip").iter();
        let Some(ip) = values
            .next()
            .and_then(|s| s.to_str().ok())
            .and_then(|s| s.parse::<IpAddr>().ok())
        else {
            return Self::Unknown;
        };
        if values.next().is_some() {
            return Self::Unknown;
        }
        let ip = ip.to_canonical();
        if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
            return Self::Unknown;
        }
        Self::Peer(ip)
    }

    pub(super) async fn direct(self, state: &AppState) -> bool {
        self.check(state, false).await
    }

    // Never reuse a previous route decision when saving the policy.
    pub(super) async fn direct_for_write(self, state: &AppState) -> bool {
        self.check(state, true).await
    }

    async fn check(self, state: &AppState, refresh: bool) -> bool {
        match self {
            Self::Peer(ip) => {
                eligible(ip) && state.terminal.access.network.permits(ip, refresh).await
            }
            #[cfg(test)]
            Self::LocalTest => true,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};
    #[test]
    fn requires_on_link_route_and_excludes_gateways_local_and_tunnel_peers() {
        let table: Vec<Route> = from_value(json!([
            {"dst":"default","gateway":"192.168.31.1","dev":"ens33"},
            {"dst":"192.168.31.0/24","scope":"link","protocol":"kernel","dev":"ens33"},
            {"dst":"2001:db8:1::/64","protocol":"ra","dev":"ens33"},
            {"dst":"192.168.31.0/24","scope":"link","protocol":"kernel","dev":"tun0"}
        ]))
        .unwrap();
        let test = |peer: &str, selected: serde_json::Value| {
            via_lan(
                peer.parse().unwrap(),
                &from_value(selected).unwrap(),
                &table,
            )
        };
        let nic = json!({"dev":"ens33"});
        assert!(test("192.168.31.21", nic.clone()));
        assert!(test("2001:db8:1::5", nic.clone()));
        for ip in [
            "192.168.50.20",
            "192.168.31.1",
            "127.0.0.1",
            "100.64.1.1",
            "2001:db8:2::5",
            "::1",
        ] {
            assert!(!test(ip, nic.clone()), "{ip}");
        }
        for path in [
            json!({"dev":"tun0"}),
            json!({"dev":"ens33","gateway":"192.168.31.1"}),
            json!({"dev":"ens33","type":"local"}),
            json!({"dev":"ens33","via":{"family":"inet6","host":"fe80::1"}}),
            json!({"dev":"ens33","nhid":42}),
            json!({"dev":"ens33","encap":"seg6"}),
            json!({"dev":"ens33","flags":["linkdown"]}),
        ] {
            assert!(!test("192.168.31.21", path));
        }
    }
}
