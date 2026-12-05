use std::{ffi::OsString, process::Stdio};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use tokio::process::Command;

use super::log_tail::LogTailReader;
use super::*;

const JOURNAL_QUERY_TIMEOUT: Duration = Duration::from_secs(5);
static JOURNAL_QUERY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LOG_READER: tokio::sync::Mutex<LogTailReader> =
    tokio::sync::Mutex::const_new(LogTailReader::new());

pub(super) async fn query_recent_ssh_logs(limit: usize) -> Vec<Value> {
    let mut command = Command::new("journalctl");
    command.args([
        "-u",
        "ssh",
        "-u",
        "sshd",
        "-n",
        &limit.to_string(),
        "-o",
        "json",
    ]);
    if let Some(stdout) = read_journal(command, JOURNAL_QUERY_TIMEOUT).await
        && !stdout.is_empty()
    {
        let entries = tokio::task::spawn_blocking(move || {
            String::from_utf8_lossy(&stdout)
                .lines()
                .filter_map(parse_journal_line)
                .collect::<Vec<_>>()
        })
        .await;
        if let Ok(entries) = entries
            && !entries.is_empty()
        {
            return entries;
        }
    }

    let mut reader = LOG_READER.lock().await;
    tokio::task::spawn_blocking(move || {
        query_auth_log(
            &mut reader,
            AUTH_LOG_CANDIDATES.iter().map(Path::new),
            limit,
        )
    })
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(%error, "SSH log reader task failed");
        Vec::new()
    })
}

async fn read_journal(mut command: Command, timeout: Duration) -> Option<Vec<u8>> {
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    match tokio_time::timeout(timeout, async {
        let _guard = JOURNAL_QUERY.lock().await;
        command.output().await
    })
    .await
    {
        Ok(Ok(output)) if output.status.success() => Some(output.stdout),
        Err(_) => {
            tracing::debug!("SSH journal query timed out");
            None
        }
        _ => None,
    }
}

pub(super) fn parse_journal_line(line: &str) -> Option<Value> {
    let value = serde_json::from_str::<Value>(line).ok()?;
    let message = value.get("MESSAGE").and_then(Value::as_str)?;
    let micros = value
        .get("__REALTIME_TIMESTAMP")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or_default();
    let happened_at = if micros > 0 {
        millis_to_iso(micros / 1000)
    } else {
        time_utils::now_iso()
    };
    parse_ssh_message(message, &happened_at, "journal")
}

pub(super) fn query_auth_log<'a>(
    reader: &mut LogTailReader,
    paths: impl IntoIterator<Item = &'a Path>,
    limit: usize,
) -> Vec<Value> {
    let mut entries = Vec::new();
    for path in paths {
        let Ok(lines) = reader.read(path) else {
            continue;
        };
        for line in lines.iter().rev() {
            if entries.len() >= limit {
                break;
            }
            if !line.to_ascii_lowercase().contains("sshd") {
                continue;
            }
            if let Some((happened_at, message)) = parse_syslog_line(line)
                && let Some(entry) = parse_ssh_message(&message, &happened_at, "auth.log")
            {
                entries.push(entry);
            }
        }
        if !entries.is_empty() {
            break;
        }
    }
    entries
}

pub(super) fn parse_ssh_message(message: &str, happened_at: &str, source: &str) -> Option<Value> {
    let message = message.trim();
    if message.is_empty() {
        return None;
    }
    let lower = message.to_ascii_lowercase();
    let (outcome, invalid_user, marker) = if lower.contains("accepted ") {
        ("success", false, " for ")
    } else if lower.contains("failed ") && lower.contains(" for invalid user ") {
        ("failure", true, " for invalid user ")
    } else if lower.contains("failed ") {
        ("failure", false, " for ")
    } else {
        return None;
    };
    let ip = extract_between(message, " from ", " port ").and_then(|value| {
        let ip = normalize_ip(value);
        if ip.is_empty() { None } else { Some(ip) }
    })?;
    let port = extract_after(message, " port ")
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|port| *port > 0 && *port <= 65535);
    let auth_method = message
        .split_whitespace()
        .nth(1)
        .map(str::to_string)
        .filter(|value| !value.is_empty());
    let username = extract_between(message, marker, " from ")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("-");
    let id = fingerprint(&[source, happened_at, outcome, username, &ip, message].join("|"));
    let mut entry = json!({
        "id": id,
        "happened_at": happened_at,
        "outcome": outcome,
        "username": username,
        "invalid_user": invalid_user,
        "ip": ip,
        "service": "sshd",
        "source": source,
        "raw": message
    });
    if let Some(port) = port {
        entry["port"] = json!(port);
    }
    if let Some(auth_method) = auth_method {
        entry["auth_method"] = json!(auth_method);
    }
    Some(entry)
}

pub(super) fn parse_syslog_line(line: &str) -> Option<(String, String)> {
    let mut parts = line.split_whitespace();
    let month = parts.next()?;
    let day = parts.next()?.parse::<u8>().ok()?;
    let time_text = parts.next()?;
    let _host = parts.next()?;
    let message = parts.collect::<Vec<_>>().join(" ");
    let month = match month {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let mut t = time_text.split(':');
    let hour = t.next()?.parse::<u8>().ok()?;
    let minute = t.next()?.parse::<u8>().ok()?;
    let second = t.next()?.parse::<u8>().ok()?;
    let now = time::OffsetDateTime::now_utc();
    let date =
        time::Date::from_calendar_date(now.year(), time::Month::try_from(month).ok()?, day).ok()?;
    let time_value = time::Time::from_hms(hour, minute, second).ok()?;
    let mut happened_at = date.with_time(time_value).assume_utc();
    if happened_at > now + time::Duration::days(1) {
        happened_at = happened_at.replace_year(now.year() - 1).ok()?;
    }
    Some((
        happened_at
            .format(&time::format_description::well_known::Rfc3339)
            .ok()?,
        message,
    ))
}

pub(super) fn detect_log_source() -> &'static str {
    if journalctl_available() {
        return "journal";
    }
    if AUTH_LOG_CANDIDATES
        .iter()
        .any(|path| Path::new(path).is_file())
    {
        return "auth.log";
    }
    "unavailable"
}

fn journalctl_available() -> bool {
    // Detect the executable without delaying maintenance or treating a
    // temporarily unresponsive journal as a reason to clear firewall rules.
    let path = std::env::var_os("PATH").unwrap_or_else(|| {
        if cfg!(unix) {
            OsString::from("/usr/bin:/bin")
        } else {
            OsString::new()
        }
    });
    let tool = if cfg!(windows) {
        "journalctl.exe"
    } else {
        "journalctl"
    };
    std::env::split_paths(&path).any(|directory| {
        let Ok(metadata) = directory.join(tool).metadata() else {
            return false;
        };
        #[cfg(unix)]
        if metadata.permissions().mode() & 0o111 == 0 {
            return false;
        }
        metadata.is_file()
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stalled_journal_query_releases_the_gate() {
        let mut blocked = Command::new("/bin/sh");
        blocked.args(["-c", "exec /bin/sleep 30"]);
        assert!(
            read_journal(blocked, Duration::from_millis(50))
                .await
                .is_none()
        );

        let mut next = Command::new("/bin/sh");
        next.args(["-c", "printf journal"]);
        assert_eq!(
            read_journal(next, Duration::from_secs(2)).await.as_deref(),
            Some(b"journal".as_slice())
        );
    }
}
