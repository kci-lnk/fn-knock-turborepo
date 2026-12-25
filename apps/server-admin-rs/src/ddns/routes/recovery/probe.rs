use super::*;
use std::net::SocketAddr;

// TCP handshakes only. A DNS outage cannot by itself make these fail.
// Two unrelated providers, independent of the HTTP public-address services.
const DIRECT: [&str; 2] = ["[2606:4700:4700::1111]:443", "[2400:3200::1]:443"];

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Evidence {
    Reachable(Vec<Ipv6Addr>),
    Missing,
    Offline,
    Inconclusive,
}

async fn connect(name: &str, source: Ipv6Addr, dest: SocketAddr) -> anyhow::Result<bool> {
    let socket = tokio::net::TcpSocket::new_v6()?;
    #[cfg(target_os = "linux")]
    socket.bind_device(Some(name.as_bytes()))?;
    #[cfg(not(target_os = "linux"))]
    let _ = name;
    socket.bind(SocketAddr::new(source.into(), 0))?;
    match tokio_time::timeout(Duration::from_secs(4), socket.connect(dest)).await {
        Ok(Ok(_)) => Ok(true),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => Ok(true),
        Ok(Err(e))
            if !matches!(
                e.kind(),
                std::io::ErrorKind::NetworkUnreachable
                    | std::io::ErrorKind::HostUnreachable
                    | std::io::ErrorKind::TimedOut
            ) =>
        {
            Err(e.into())
        }
        _ => Ok(false),
    }
}

async fn destinations(state: &AppState) -> anyhow::Result<Vec<SocketAddr>> {
    let settings = parse_settings(
        state
            .storage
            .store
            .get_string_value(DDNS_SETTINGS)
            .await?
            .as_deref(),
    );
    let mut dests = DIRECT
        .iter()
        .map(|s| s.parse::<SocketAddr>())
        .collect::<Result<Vec<_>, _>>()?;
    let mut tasks = JoinSet::new();
    for src in settings["publicCheckSources"]["ipv6"]
        .as_array()
        .into_iter()
        .flatten()
        .take(4)
    {
        let Some(url) = src.as_str().and_then(|s| Url::parse(s).ok()) else {
            continue;
        };
        let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
            continue;
        };
        let host = host.to_owned();
        tasks.spawn(async move {
            tokio_time::timeout(Duration::from_secs(3), lookup_host((host, port)))
                .await
                .ok()?
                .ok()?
                .find(|a| matches!(a.ip(),IpAddr::V6(ip) if is_global_ipv6(ip)))
        });
    }
    while let Some(result) = tasks.join_next().await {
        if let Ok(Some(addr)) = result
            && !dests.contains(&addr)
        {
            dests.push(addr);
        }
    }
    Ok(dests)
}

pub(super) async fn check(state: &AppState, device: &Device) -> anyhow::Result<Evidence> {
    let sources = host::addresses(device).await?;
    if sources.is_empty() {
        return Ok(Evidence::Missing);
    }
    if sources.len() > 16 {
        return Ok(Evidence::Inconclusive);
    }
    let dests = destinations(state).await?;
    let mut tasks = JoinSet::new();
    for source in sources {
        for &dest in &dests {
            let name = device.name.clone();
            tasks.spawn(async move { connect(&name, source, dest).await.map(|ok| (source, ok)) });
        }
    }
    let mut live = BTreeSet::new();
    let mut incomplete = dests.len() == DIRECT.len();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(Ok((source, true))) => {
                live.insert(source);
            }
            Ok(Ok((_, false))) => {}
            _ => incomplete = true,
        }
    }
    Ok(if !live.is_empty() {
        Evidence::Reachable(live.into_iter().collect())
    } else if !discovery::defaults().await?.contains(&device.name) {
        Evidence::Missing
    } else if incomplete {
        Evidence::Inconclusive
    } else {
        Evidence::Offline
    })
}
