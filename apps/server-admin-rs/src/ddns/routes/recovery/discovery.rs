//! Read-only discovery shared by the settings page and the recovery worker.
use anyhow::{Context, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::Duration,
};
use tokio::{process::Command, time as tokio_time};
use uuid::Uuid;

const IP: &str = "/usr/sbin/ip";
const NMCLI: &str = "/usr/bin/nmcli";

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, Deserialize)]
pub(super) struct Device {
    pub name: String,
    pub uuid: String,
    pub mac: String,
}

pub(super) async fn output(program: &str, args: &[&str]) -> anyhow::Result<String> {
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

pub(super) async fn ip(args: &[&str]) -> anyhow::Result<Vec<Value>> {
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

pub(super) async fn defaults() -> anyhow::Result<BTreeSet<String>> {
    Ok(ip(&["-j", "-6", "route", "show", "default"])
        .await?
        .iter()
        .filter_map(|route| route["dev"].as_str().map(str::to_owned))
        .collect())
}

#[derive(Debug, thiserror::Error, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum Stage {
    #[error("cannot list NetworkManager devices")]
    NetworkManager,
    #[error("cannot read network device information")]
    Device,
    #[error("cannot read NetworkManager IPv6 method")]
    Profile,
    #[error("cannot read IPv6 default routes")]
    Routes,
}

#[derive(Default)]
pub(super) struct Scan {
    devices: Vec<Device>,
    excluded: BTreeMap<String, &'static str>,
    defaults: BTreeSet<String>,
}

async fn inspect(
    lines: &str,
    root: &Path,
    method: impl AsyncFn(&str) -> anyhow::Result<String>,
) -> anyhow::Result<Scan> {
    let mut scan = Scan::default();
    for line in lines.lines() {
        let parts: Vec<_> = line.split(':').collect();
        let [name, kind, state, uuid] = parts.as_slice() else {
            continue;
        };
        if !valid_name(name) {
            continue;
        }
        let base = root.join(name);
        // Ignore loopback and container plumbing in the diagnostic list.
        if *kind == "loopback" || (*state == "unmanaged" && !base.join("device").exists()) {
            continue;
        }
        let reason = if *kind != "ethernet" {
            "type"
        } else if *state != "connected" {
            "inactive"
        } else if Uuid::parse_str(uuid).is_err() {
            "identity"
        } else if !base.join("device").try_exists().context(Stage::Device)? {
            "virtual"
        } else if base.join("master").try_exists().context(Stage::Device)? {
            "member"
        } else {
            let mac = fs::read_to_string(base.join("address"))
                .context(Stage::Device)?
                .trim()
                .to_owned();
            if mac.len() != 17 || !mac.bytes().all(|b| b == b':' || b.is_ascii_hexdigit()) {
                "identity"
            } else {
                match method(uuid).await.context(Stage::Profile)?.as_str() {
                    "auto" => {
                        scan.devices.push(Device {
                            name: name.to_string(),
                            uuid: uuid.to_string(),
                            mac,
                        });
                        continue;
                    }
                    "manual" => "manual",
                    "dhcp" => "dhcp",
                    "disabled" | "ignore" => "disabled",
                    _ => "method",
                }
            }
        };
        scan.excluded.insert(name.to_string(), reason);
    }
    Ok(scan)
}

async fn enumerate() -> anyhow::Result<Scan> {
    let lines = output(
        NMCLI,
        &["-t", "-f", "DEVICE,TYPE,STATE,CON-UUID", "device", "status"],
    )
    .await
    .context(Stage::NetworkManager)?;
    inspect(&lines, Path::new("/sys/class/net"), async |uuid| {
        output(
            NMCLI,
            &["-g", "ipv6.method", "connection", "show", "uuid", uuid],
        )
        .await
    })
    .await
}

// Revalidate identity from the host for every privileged operation, never
// from the names or diagnostics cached for the settings page.
pub(super) async fn devices() -> anyhow::Result<Vec<Device>> {
    Ok(enumerate().await?.devices)
}

pub(super) async fn scan() -> anyhow::Result<Scan> {
    let mut scan = enumerate().await?;
    scan.defaults = defaults().await.context(Stage::Routes)?;
    Ok(scan)
}

// Only publish display fields. A manual scan cannot change live addresses,
// the saved device, incident state, or the worker's probe schedule.
pub(super) fn publish(
    data: &mut Value,
    result: anyhow::Result<Scan>,
) -> anyhow::Result<Vec<Device>> {
    let scan = match result {
        Ok(scan) => scan,
        Err(err) => {
            data["interfaces"] = json!([]);
            data["detected"] = json!("");
            data["excludedInterfaces"] = json!({});
            data["discoveryError"] = json!(
                err.downcast_ref::<Stage>()
                    .unwrap_or(&Stage::NetworkManager)
            );
            return Err(err);
        }
    };
    let detected = scan
        .devices
        .iter()
        .find(|d| scan.defaults.len() == 1 && scan.defaults.contains(&d.name));
    data["detected"] = json!(detected.map(|d| d.name.as_str()).unwrap_or(""));
    data["interfaces"] = json!(scan.devices.iter().map(|d| &d.name).collect::<Vec<_>>());
    data["excludedInterfaces"] = json!(scan.excluded);
    data["discoveryError"] = Value::Null;
    Ok(scan.devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "1c6368f6-b93b-4b2d-b9a7-8ebfefc55e03";
    const MAC: &str = "00:11:22:33:44:55";

    fn physical(root: &Path, name: &str) {
        let base = root.join(name);
        fs::create_dir_all(base.join("device")).unwrap();
        fs::write(base.join("address"), MAC).unwrap();
    }

    #[tokio::test]
    async fn discovery_requires_a_standalone_active_physical_auto_profile() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        physical(root, "ens33");
        physical(root, "eth0");
        fs::create_dir(root.join("eth0/master")).unwrap();
        let lines = format!(
            "ens33:ethernet:connected:{UUID}
eth0:ethernet:connected:{UUID}
eth1:ethernet:disconnected:
eth2:ethernet:connected:invalid
eth3:ethernet:connected (externally):{UUID}
br0:bridge:connected:{UUID}
bond0:bond:connected:{UUID}
veth0:ethernet:connected:{UUID}
../bad:ethernet:connected:{UUID}"
        );
        let mut scan = inspect(&lines, root, async |_| Ok("auto".into()))
            .await
            .unwrap();
        assert_eq!(
            scan.devices,
            [Device {
                name: "ens33".into(),
                uuid: UUID.into(),
                mac: MAC.into()
            }]
        );
        assert_eq!(scan.excluded["eth0"], "member");
        assert_eq!(scan.excluded["eth1"], "inactive");
        assert_eq!(scan.excluded["eth2"], "identity");
        assert_eq!(scan.excluded["eth3"], "inactive");
        assert_eq!(scan.excluded["br0"], "type");
        assert_eq!(scan.excluded["bond0"], "type");
        assert_eq!(scan.excluded["veth0"], "virtual");
        scan.defaults.insert("ens33".into());
        let mut data = Value::Null;
        publish(&mut data, Ok(scan)).unwrap();
        assert_eq!(data["interfaces"], json!(["ens33"]));
        assert_eq!(data["detected"], "ens33");
        assert!(!data.to_string().contains(MAC));
        assert!(!data.to_string().contains(UUID));
        assert!(!data.to_string().contains("../bad"));
        for method in ["manual", "dhcp", "disabled", "ignore", "shared"] {
            let scan = inspect(&lines, root, async |_| Ok(method.into()))
                .await
                .unwrap();
            assert!(scan.devices.is_empty());
            assert!(scan.excluded.contains_key("ens33"));
        }
    }

    #[tokio::test]
    async fn failed_scan_clears_stale_choices_and_never_changes_probe_state() {
        let dir = tempfile::tempdir().unwrap();
        physical(dir.path(), "ens33");
        let lines = format!("ens33:ethernet:connected:{UUID}");
        let mut data = json!({"interfaces":["old"],"detected":"old","enabled":true,
            "revision":"saved","live":["240e::1"],"phase":"healthy","checkedAt":123});
        let result = inspect(&lines, dir.path(), async |_| anyhow::bail!("private")).await;
        assert!(publish(&mut data, result).is_err());
        assert_eq!(data["discoveryError"], "profile");
        assert!(!data.to_string().contains("private"));
        assert_eq!(data["interfaces"], json!([]));
        assert_eq!(data["detected"], "");
        let mut scan = inspect(&lines, dir.path(), async |_| Ok("auto".into()))
            .await
            .unwrap();
        scan.defaults.extend(["ens33".into(), "eth0".into()]);
        publish(&mut data, Ok(scan)).unwrap();
        assert_eq!(data["interfaces"], json!(["ens33"]));
        assert_eq!(data["detected"], "");
        assert!(data["discoveryError"].is_null());
        assert_eq!(data["phase"], "healthy");
        assert_eq!(data["live"], json!(["240e::1"]));
        assert_eq!(data["checkedAt"], 123);
        assert_eq!(data["revision"], "saved");
        assert_eq!(data["enabled"], true);
    }
}
