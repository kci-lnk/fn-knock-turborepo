//! Keep host operations narrow: no shell, no profile edits, no device down/up.
use super::*;
use anyhow::{Context, ensure};
use tokio::process::Command;

const NM: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const IP: &str = "/usr/sbin/ip";
const NMCLI: &str = "/usr/bin/nmcli";

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, Deserialize)]
pub(super) struct Device {
    pub name: String,
    pub uuid: String,
    pub mac: String,
}

pub(super) fn supported(state: &AppState) -> bool {
    let profile = crate::runtime_profile::get_runtime_profile(state);
    profile.deployment_target == "fpk" && profile.is_linux && profile.is_root_process
}

async fn output(program: &str, args: &[&str]) -> anyhow::Result<String> {
    let result = tokio_time::timeout(
        Duration::from_secs(5),
        Command::new(program)
            .env("LC_ALL", "C")
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    ensure!(
        result.status.success(),
        "{program} returned {}",
        result.status
    );
    Ok(String::from_utf8(result.stdout)?.trim().to_owned())
}

async fn ip(args: &[&str]) -> anyhow::Result<Vec<Value>> {
    Ok(serde_json::from_str(&output(IP, args).await?)?)
}

pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() < 16
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

pub(super) async fn devices() -> anyhow::Result<Vec<Device>> {
    let mut devices = vec![];
    let lines = output(
        NMCLI,
        &["-t", "-f", "DEVICE,TYPE,STATE,CON-UUID", "device", "status"],
    )
    .await?;
    for line in lines.lines() {
        let parts: Vec<_> = line.split(':').collect();
        let [name, "ethernet", "connected", uuid] = parts.as_slice() else {
            continue;
        };
        if !valid_name(name) || Uuid::parse_str(uuid).is_err() {
            continue;
        }
        let base = std::path::Path::new("/sys/class/net").join(name);
        if !base.join("device").exists() || base.join("master").exists() {
            continue;
        }
        let mac = fs::read_to_string(base.join("address"))?.trim().to_owned();
        if mac.len() != 17 || !mac.bytes().all(|b| b == b':' || b.is_ascii_hexdigit()) {
            continue;
        }
        if output(
            NMCLI,
            &["-g", "ipv6.method", "connection", "show", "uuid", uuid],
        )
        .await?
            != "auto"
        {
            continue;
        }
        devices.push(Device {
            name: name.to_string(),
            uuid: uuid.to_string(),
            mac,
        });
    }
    Ok(devices)
}

pub(super) async fn defaults() -> anyhow::Result<BTreeSet<String>> {
    Ok(ip(&["-j", "-6", "route", "show", "default"])
        .await?
        .iter()
        .filter_map(|route| route["dev"].as_str().map(str::to_owned))
        .collect())
}

pub(super) async fn addresses(device: &Device) -> anyhow::Result<Vec<Ipv6Addr>> {
    let rows = ip(&["-j", "-6", "address", "show", "dev", &device.name]).await?;
    let addresses = rows
        .first()
        .and_then(|r| r["addr_info"].as_array())
        .context("missing addr_info")?;
    Ok(addresses
        .iter()
        .filter(|a| {
            a["scope"] == "global"
                && a["preferred_life_time"] != 0
                && ["deprecated", "tentative", "dadfailed"]
                    .iter()
                    .all(|flag| a[*flag] != true)
        })
        .filter_map(|a| a["local"].as_str()?.parse::<Ipv6Addr>().ok())
        .filter(|a| is_global_ipv6(*a))
        .collect())
}

// Solicit one advertisement on the saved link after confirmed connectivity loss.
// The kernel supplies the ICMPv6 checksum and the scope limits it to this link.
#[cfg(target_os = "linux")]
pub(super) fn solicit(device: &Device) -> anyhow::Result<()> {
    use socket2::{Domain, Protocol, Socket, Type};
    let index: u32 = fs::read_to_string(format!("/sys/class/net/{}/ifindex", device.name))?
        .trim()
        .parse()?;
    ensure!(index != 0);
    let socket = Socket::new(
        Domain::IPV6,
        Type::from(libc::SOCK_RAW),
        Some(Protocol::ICMPV6),
    )?;
    socket.set_multicast_hops_v6(255)?;
    socket.set_nonblocking(true)?;
    let dst = std::net::SocketAddrV6::new("ff02::2".parse()?, 0, 0, index);
    socket.send_to(&[133, 0, 0, 0, 0, 0, 0, 0], &dst.into())?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub(super) fn solicit(_: &Device) -> anyhow::Result<()> {
    anyhow::bail!("unsupported platform")
}

async fn bus(args: &[&str]) -> anyhow::Result<Value> {
    let mut command = vec!["--system", "--json=short"];
    command.extend_from_slice(args);
    let response = output("/usr/bin/busctl", &command).await?;
    if response.is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_str::<Value>(&response)?["data"].take())
}

async fn call(args: &[&str]) -> anyhow::Result<Value> {
    let mut command = vec!["call", NM, ROOT, NM];
    command.extend_from_slice(args);
    bus(&command).await
}

fn path(v: &Value, group: &str) -> anyhow::Result<String> {
    let id = v.as_str().context("missing NM path")?;
    ensure!(
        id.strip_prefix(&format!("{ROOT}/{group}/"))
            .is_some_and(|tail| tail.parse::<u32>().is_ok()),
        "invalid NM path"
    );
    Ok(id.to_owned())
}

async fn active_profile(d: &Device) -> anyhow::Result<(String, String)> {
    let dev = path(
        &call(&["GetDeviceByIpIface", "s", &d.name]).await?[0],
        "Devices",
    )?;
    let active = path(
        &bus(&[
            "get-property",
            NM,
            &dev,
            "org.freedesktop.NetworkManager.Device",
            "ActiveConnection",
        ])
        .await?,
        "ActiveConnection",
    )?;
    let active = active.as_str();
    let prop = |key| async move {
        bus(&[
            "get-property",
            NM,
            active,
            "org.freedesktop.NetworkManager.Connection.Active",
            key,
        ])
        .await
    };
    ensure!(
        prop("Uuid").await? == d.uuid
            && prop("Devices").await? == json!([dev])
            && prop("State").await? == 2,
        "active connection changed"
    );
    let profile = path(&prop("Connection").await?, "Settings")?;
    Ok((dev, profile))
}

#[derive(PartialEq)]
struct Management {
    ipv4: BTreeSet<String>,
    gateways: BTreeSet<String>,
}
async fn management(d: &Device) -> anyhow::Result<Management> {
    let rows = ip(&["-j", "-4", "address", "show", "dev", &d.name]).await?;
    let ipv4 = rows
        .iter()
        .filter_map(|v| v["addr_info"].as_array())
        .flatten()
        .filter_map(|v| v["local"].as_str().map(str::to_owned))
        .collect();
    let gateways = ip(&["-j", "-4", "route", "show", "default", "dev", &d.name])
        .await?
        .iter()
        .filter_map(|v| v["gateway"].as_str().map(str::to_owned))
        .collect();
    Ok(Management { ipv4, gateways })
}

async fn reachable(d: &Device, gw: &str) -> bool {
    output(
        "/usr/bin/ping",
        &["-4", "-n", "-c", "1", "-W", "2", "-I", &d.name, gw],
    )
    .await
    .is_ok()
}

pub(super) struct Checkpoint {
    checkpoint: String,
    dev: String,
    profile: String,
    before: Management,
    responding: Vec<String>,
}
impl Checkpoint {
    pub async fn create(d: &Device) -> anyhow::Result<Self> {
        let (dev, profile) = active_profile(d).await?;
        let before = management(d).await?;
        ensure!(!before.ipv4.is_empty(), "cannot verify management address");
        let mut responding = vec![];
        for gw in &before.gateways {
            if reachable(d, gw).await {
                responding.push(gw.clone());
            }
        }
        let checkpoint = path(
            &call(&["CheckpointCreate", "aouu", "1", &dev, "120", "0"]).await?[0],
            "Checkpoint",
        )?;
        Ok(Self {
            checkpoint,
            dev,
            profile,
            before,
            responding,
        })
    }
}
#[async_trait::async_trait]
impl Activation for Checkpoint {
    async fn commit(&self) -> anyhow::Result<()> {
        call(&["CheckpointDestroy", "o", &self.checkpoint]).await?;
        Ok(())
    }
    async fn rollback(&self) -> anyhow::Result<()> {
        let value = call(&["CheckpointRollback", "o", &self.checkpoint]).await?;
        ensure!(value[0][&self.dev] == 0, "NM rollback not confirmed");
        Ok(())
    }
    async fn activate(&self, d: &Device) -> anyhow::Result<()> {
        ensure!(
            active_profile(d).await? == (self.dev.clone(), self.profile.clone()),
            "stale connection"
        );
        let active = path(
            &call(&["ActivateConnection", "ooo", &self.profile, &self.dev, "/"]).await?[0],
            "ActiveConnection",
        )?;
        for _ in 0..15 {
            tokio_time::sleep(Duration::from_secs(2)).await;
            let state = bus(&[
                "get-property",
                NM,
                &active,
                "org.freedesktop.NetworkManager.Connection.Active",
                "State",
            ])
            .await?;
            if state != 2 || management(d).await? != self.before {
                continue;
            }
            let mut ok = true;
            for gw in &self.responding {
                ok &= reachable(d, gw).await;
            }
            if ok && active_profile(d).await? == (self.dev.clone(), self.profile.clone()) {
                return Ok(());
            }
        }
        anyhow::bail!("management path not restored")
    }
}
