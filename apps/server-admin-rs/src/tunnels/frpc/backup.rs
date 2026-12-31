use super::*;
use anyhow::{Context, ensure};
use std::collections::BTreeSet;

const MARKER: &str = "fn_knock:runtime:frpc-restore";
const MAX_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Snapshot {
    version: u8,
    instances: Vec<Instance>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Instance {
    id: String,
    toml: String,
    #[serde(default)]
    desired_running: bool,
}

fn validate_id(id: &str) -> anyhow::Result<()> {
    ensure!(
        sanitize_instance_id(id).as_deref() == Some(id),
        "Invalid FRP instance ID"
    );
    Ok(())
}

fn config_path(state: &AppState, id: &str) -> PathBuf {
    if id == FRPC_PRIMARY_INSTANCE_ID {
        primary_config_path(state)
    } else {
        extra_instance_paths(state, id).1
    }
}

async fn check_path(state: &AppState, path: &Path) -> anyhow::Result<()> {
    let root = &state.settings.data_dir;
    let mut current = root.clone();
    for part in path.strip_prefix(root)?.components() {
        ensure!(
            matches!(part, std::path::Component::Normal(_)),
            "Invalid FRP path"
        );
        current.push(part);
        match fs::symlink_metadata(&current).await {
            Ok(m) => ensure!(
                if current == path {
                    m.is_file()
                } else {
                    m.is_dir()
                },
                "Unsafe FRP file or directory"
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn validate_toml(content: &str) -> anyhow::Result<toml::Table> {
    // Parser errors include excerpts of the source (which may contain tokens).
    let table =
        toml::from_str::<toml::Table>(content).map_err(|_| anyhow::anyhow!("Invalid FRP TOML"))?;
    ensure!(!table.is_empty(), "Empty FRP TOML");
    Ok(table)
}

pub(crate) async fn export(
    state: &AppState,
    entries: &mut Vec<Value>,
) -> anyhow::Result<Option<Snapshot>> {
    let store = &state.storage.store;
    let Some(raw) = store.get_string_value(INSTANCE_IDS_KEY).await? else {
        ensure!(
            !fs::try_exists(primary_config_path(state)).await?,
            "Missing FRP instance index"
        );
        return Ok(None);
    };
    let ids: Vec<String> = serde_json::from_str(&raw)?;
    validate_ids(&ids)?;
    entries.push(string_entry(INSTANCE_IDS_KEY, serde_json::to_string(&ids)?));
    entries.push(string_entry(
        PRIMARY_INSTANCE_ID_KEY,
        FRPC_PRIMARY_INSTANCE_ID,
    ));
    let mut instances = Vec::new();
    let mut remaining = MAX_BYTES;
    for id in ids {
        let path = config_path(state, &id);
        let meta = read_meta(store, state, &id)
            .await?
            .context("Missing FRP metadata")?;
        ensure!(
            meta.id == id
                && meta.is_primary == (id == FRPC_PRIMARY_INSTANCE_ID)
                && Path::new(&meta.config_path) == path,
            "FRP metadata path mismatch"
        );
        entries.push(string_entry(
            &instance_key(&id, "meta"),
            serde_json::to_string(&meta)?,
        ));
        check_path(state, &path).await?;
        // Never call read_config_for_meta here. It creates a blank file on a miss.
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_NOFOLLOW);
        let file = options
            .open(path)
            .await
            .context("Missing FRP configuration")?;
        let bytes = crate::fs_utils::read_open_file_limited(file, remaining).await?;
        remaining -= bytes.len();
        let toml = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("Invalid FRP encoding"))?;
        validate_toml(&toml)?;
        let desired_running = read_runtime(store, &id).await?.desired_running;
        instances.push(Instance {
            id,
            toml,
            desired_running,
        });
    }
    Ok(Some(Snapshot {
        version: 1,
        instances,
    }))
}

fn validate_ids(ids: &[String]) -> anyhow::Result<()> {
    ensure!(
        ids.len() <= EXTRA_INSTANCE_LIMIT + 1
            && ids.iter().any(|id| id == FRPC_PRIMARY_INSTANCE_ID),
        "Invalid FRP instance list"
    );
    let mut seen = BTreeSet::new();
    for id in ids {
        validate_id(id)?;
        ensure!(
            seen.insert(id.to_ascii_lowercase()),
            "Duplicate FRP instance"
        );
    }
    Ok(())
}

fn key(entry: &Value) -> &str {
    entry["key"].as_str().unwrap_or_default()
}
pub(crate) fn is_instance_key(k: &str) -> bool {
    k.starts_with("fn_knock:frpc:v2:")
}
pub(crate) fn snapshot_key(k: &str) -> bool {
    is_instance_key(k) && k.ends_with(":runtime")
}

fn string_entry(k: &str, v: impl Into<String>) -> Value {
    json!({"key":k,"type":"string","ttl_ms":null,"value":v.into()})
}

fn decoded<T: serde::de::DeserializeOwned>(entries: &[Value], k: &str) -> anyhow::Result<T> {
    let entry = entries
        .iter()
        .find(|e| key(e) == k)
        .context("Missing FRP entry")?;
    ensure!(
        entry["type"] == "string" && entry["ttl_ms"].is_null(),
        "Invalid FRP entry"
    );
    Ok(serde_json::from_str(
        entry["value"].as_str().context("Invalid FRP data")?,
    )?)
}

#[derive(Default)]
pub(crate) struct Dependencies {
    pub(crate) component: bool,
    pub(crate) external: bool,
}

impl Dependencies {
    fn inspect(&mut self, i: &Instance) -> anyhow::Result<()> {
        let config = validate_toml(&i.toml)?;
        self.component |= i.desired_running
            || config
                .get("serverAddr")
                .and_then(toml::Value::as_str)
                .is_some_and(|addr| !addr.trim().is_empty());
        let tls = config.get("transport").and_then(|t| t.get("tls"));
        let source = config.get("auth").and_then(|a| a.get("tokenSource"));
        self.external |= config
            .get("includes")
            .and_then(toml::Value::as_array)
            .is_some_and(|a| !a.is_empty())
            || source.and_then(|s| s.get("file")).is_some()
            || ["certFile", "keyFile", "trustedCaFile"]
                .iter()
                .any(|k| tls.and_then(|t| t.get(*k)).is_some());
        Ok(())
    }
}

impl Snapshot {
    // Rebuild every path and runtime from local conventions. Never install a PID,
    // executable or working directory supplied by another machine.
    pub(crate) fn normalize(
        &self,
        state: &AppState,
        entries: &mut Vec<Value>,
    ) -> anyhow::Result<Dependencies> {
        let mut dependencies = Dependencies::default();
        ensure!(self.version == 1, "Unsupported FRP backup version");
        let ids: Vec<String> = decoded(entries, INSTANCE_IDS_KEY)?;
        validate_ids(&ids)?;
        ensure!(
            self.instances.len() == ids.len(),
            "FRP instance count mismatch"
        );
        for entry in entries.iter().filter(|e| is_instance_key(key(e))) {
            let k = key(entry);
            if k == PRIMARY_INSTANCE_ID_KEY {
                ensure!(
                    entry["type"] == "string"
                        && entry["ttl_ms"].is_null()
                        && entry["value"] == FRPC_PRIMARY_INSTANCE_ID,
                    "Invalid primary FRP instance"
                );
            } else {
                ensure!(
                    k == INSTANCE_IDS_KEY || ids.iter().any(|id| k == instance_key(id, "meta")),
                    "Unindexed FRP metadata"
                );
            }
        }
        let mut replacement = vec![
            string_entry(INSTANCE_IDS_KEY, serde_json::to_string(&ids)?),
            string_entry(PRIMARY_INSTANCE_ID_KEY, FRPC_PRIMARY_INSTANCE_ID),
        ];
        for id in ids {
            let i = self
                .instances
                .iter()
                .find(|v| v.id == id)
                .context("FRP instance mismatch")?;
            dependencies.inspect(i)?;
            let k = instance_key(&id, "meta");
            let meta: FrpcInstanceMeta = decoded(entries, &k)?;
            ensure!(
                meta.id == id && meta.is_primary == (id == FRPC_PRIMARY_INSTANCE_ID),
                "Invalid FRP metadata"
            );
            let local = fallback_meta(state, &id);
            let meta = FrpcInstanceMeta {
                config_path: local.config_path,
                work_dir: local.work_dir,
                ..meta
            };
            replacement.push(string_entry(&k, serde_json::to_string(&meta)?));
            replacement.push(string_entry(
                &instance_key(&id, "runtime"),
                json!({"desiredRunning":i.desired_running}).to_string(),
            ));
        }
        entries.retain(|e| !is_instance_key(key(e)));
        entries.extend(replacement);
        Ok(dependencies)
    }
}

// The marker is written in the same SQLite prefix replacement as the new index.
// A crash before that point leaves the old files authoritative, after it the new ones.
#[derive(Serialize, Deserialize)]
struct Journal {
    generation: String,
    ids: Vec<String>,
}

fn journal_dir(state: &AppState) -> PathBuf {
    frpc_dir(state).join(".restore")
}
async fn write_private(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    use tokio::io::AsyncWriteExt;
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut f = options.open(path).await?;
    f.write_all(bytes).await?;
    f.sync_all().await?;
    Ok(())
}

pub(crate) async fn recover(state: &AppState) -> anyhow::Result<()> {
    let dir = journal_dir(state);
    let manifest = dir.join("journal.json");
    if !fs::try_exists(&manifest).await? {
        return Ok(());
    }
    check_path(state, &manifest).await?;
    let journal: Journal = serde_json::from_slice(&fs::read(&manifest).await?)?;
    Uuid::parse_str(&journal.generation)?;
    validate_ids(&journal.ids)?;
    let marker = state.storage.store.get_string_value(MARKER).await?;
    if marker.as_deref() != Some(&journal.generation) {
        for id in &journal.ids {
            let path = config_path(state, id);
            check_path(state, &path).await?;
            let old = dir.join(format!("{id}.old"));
            if fs::try_exists(&old).await? {
                check_path(state, &old).await?;
                fs::rename(old, path).await?;
            } else if fs::try_exists(dir.join(format!("{id}.absent"))).await?
                && fs::try_exists(&path).await?
            {
                fs::remove_file(path).await?;
            }
        }
    }
    let done = dir.with_file_name(format!(".restored-{}", journal.generation));
    fs::rename(dir, &done).await?;
    fs::remove_dir_all(done).await?;
    Ok(())
}

pub(crate) struct Staged {
    stage: tempfile::TempDir,
    journal: Journal,
}

// Prepare every file while the previous supervisors are still running.
pub(crate) async fn stage(state: &AppState, snapshot: &Snapshot) -> anyhow::Result<Staged> {
    let dir = journal_dir(state);
    check_path(state, &dir.join("journal.json")).await?;
    fs::create_dir_all(frpc_dir(state)).await?;
    let stage = tempfile::Builder::new()
        .prefix(".frpc-stage-")
        .tempdir_in(frpc_dir(state))?;
    let mut journal = Journal {
        generation: Uuid::new_v4().to_string(),
        ids: Vec::new(),
    };
    for i in &snapshot.instances {
        let path = config_path(state, &i.id);
        check_path(state, &path).await?;
        fs::create_dir_all(path.parent().context("Missing FRP directory")?).await?;
        write_private(
            &stage.path().join(format!("{}.new", i.id)),
            i.toml.as_bytes(),
        )
        .await?;
        if fs::try_exists(&path).await? {
            let old = stage.path().join(format!("{}.old", i.id));
            if fs::hard_link(&path, &old).await.is_err() {
                fs::copy(&path, &old).await?;
                fs::File::open(&old).await?.sync_all().await?;
            }
        } else {
            write_private(&stage.path().join(format!("{}.absent", i.id)), b"").await?;
        }
        journal.ids.push(i.id.clone());
    }
    write_private(
        &stage.path().join("journal.json"),
        &serde_json::to_vec(&journal)?,
    )
    .await?;
    sync_directory(stage.path()).await?;
    Ok(Staged { stage, journal })
}

async fn sync_directory(_path: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    fs::File::open(_path).await?.sync_all().await?;
    Ok(())
}

pub(crate) async fn install(
    state: &AppState,
    staged: Staged,
    entries: &mut Vec<Value>,
) -> anyhow::Result<()> {
    let Staged { stage, journal } = staged;
    let dir = journal_dir(state);
    fs::rename(stage.path(), &dir).await?;
    sync_directory(&frpc_dir(state)).await?;
    for id in &journal.ids {
        let path = config_path(state, id);
        fs::rename(dir.join(format!("{id}.new")), &path).await?;
        sync_directory(path.parent().context("Missing FRP directory")?).await?;
    }
    entries.push(string_entry(MARKER, journal.generation));
    Ok(())
}

pub(crate) async fn detach(state: &AppState) -> anyhow::Result<()> {
    for id in read_instance_ids(&state.storage.store).await? {
        state
            .tunnel
            .supervisors
            .remove_for_restore(&supervisor_key(&id))
            .await
            .map_err(anyhow::Error::msg)?;
    }
    Ok(())
}

pub(crate) async fn resume(state: &AppState) -> anyhow::Result<()> {
    restore_on_boot(state)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))
}

pub(crate) async fn progress(state: &AppState) -> anyhow::Result<String> {
    let _guard = state.tunnel.frpc_config_lock.lock().await;
    let mut report = String::new();
    for id in read_instance_ids(&state.storage.store).await? {
        let Some(handle) = state.tunnel.supervisors.get(&supervisor_key(&id)).await else {
            continue;
        };
        let current = handle.snapshot();
        let status = if !current.desired_running {
            "disabled"
        } else if frp_executable(state).is_none() {
            "missing"
        } else if !current.running {
            "pending"
        } else if current.pid.is_some()
            && state.tunnel.frpc_connected.read().await.get(&id).copied() == current.pid
        {
            "connected"
        } else {
            "running"
        };
        report.push_str(&format!("{id} {status}\n"));
    }
    Ok(report)
}
