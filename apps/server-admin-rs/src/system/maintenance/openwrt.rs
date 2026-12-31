//! One-shot, local-only handoff from the LuCI restore package. No HTTP bypass.
use super::*;
use anyhow::{Context, ensure};
use std::path::PathBuf;

const ROOT: &str = "/etc/fn-knock/restore";

pub(crate) struct Job {
    dir: PathBuf,
}

impl Job {
    async fn status(&self, status: &str) -> anyhow::Result<()> {
        let tmp = self.dir.join("backend.tmp");
        fs::write(&tmp, status).await?;
        fs::rename(tmp, self.dir.join("backend")).await?;
        Ok(())
    }

    pub(crate) async fn ready(self, state: &AppState) {
        // Capture identity before publishing ready, which permits another job.
        let id = fs::read(self.dir.join("id")).await;
        if let Err(error) = self.status("ready").await {
            tracing::warn!(%error,"failed to acknowledge OpenWrt restore");
            return;
        }
        // Only emit status codes and sanitized instance IDs, never raw logs.
        if let Ok(id) = id {
            let monitor = state.clone();
            state.spawn_background("restore-progress", async move {
                let mut previous = String::new();
                for _ in 0..90 {
                    if monitor.shutdown.is_cancelled()
                        || fs::read(self.dir.join("id")).await.ok().as_ref() != Some(&id)
                    {
                        break;
                    }
                    if let Ok(report) = crate::frpc::backup::progress(&monitor).await
                        && report != previous
                    {
                        if fs::read(self.dir.join("id")).await.ok().as_ref() != Some(&id) {
                            break;
                        }
                        let tmp = self.dir.join("instances.tmp");
                        if fs::write(&tmp, &report).await.is_err()
                            || fs::rename(tmp, self.dir.join("instances")).await.is_err()
                        {
                            break;
                        }
                        previous = report;
                    }
                    tokio::select! {
                        _ = monitor.shutdown.cancelled()=>break,
                        _ = tokio::time::sleep(std::time::Duration::from_secs(2))=>{}
                    }
                }
            });
        }
    }

    async fn import(&self, state: &AppState) -> anyhow::Result<()> {
        let path = self.dir.join("backup.knock");
        let buffer = super::import::read_backup_archive_file(&path)
            .await
            .map_err(|_| anyhow::anyhow!("Invalid restore archive"))?;
        let guard = state
            .maintenance
            .backup_archive_work_lock
            .clone()
            .lock_owned()
            .await;
        let payload = extract_backup_payload_from_archive(buffer, guard)
            .await
            .map_err(|_| anyhow::anyhow!("Invalid or incompatible archive"))?;
        let result = apply_payload(state, payload, &Translator::from_state(state).await, true)
            .await
            .map_err(|_| anyhow::anyhow!("Configuration restore failed"))?;
        if let Some(warning) = result["frp_warnings"].as_str() {
            let _ = fs::write(self.dir.join("warning"), warning).await;
        }
        Ok(())
    }
}

pub(crate) async fn consume(state: &AppState) -> anyhow::Result<Option<Job>> {
    if state.settings.runtime_target != "openwrt" {
        return Ok(None);
    }
    consume_at(state, Path::new(ROOT)).await
}

async fn consume_at(state: &AppState, root: &Path) -> anyhow::Result<Option<Job>> {
    if !fs::try_exists(root).await? {
        return Ok(None);
    }
    let metadata = fs::symlink_metadata(root).await?;
    ensure!(metadata.is_dir(), "Invalid restore directory");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            metadata.uid() == unsafe { libc::geteuid() } && metadata.mode() & 0o077 == 0,
            "Unsafe restore directory"
        );
    }
    // The helper takes the same advisory lock for queue and cancellation
    // changes. Claiming a pending archive must be atomic with respect to both.
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let lock = options.open(root.join("lock"))?;
    lock.try_lock()
        .context("OpenWrt restore is being updated")?;
    let job = Job {
        dir: root.to_owned(),
    };
    let status = match fs::read_to_string(root.join("backend")).await {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    match status.trim() {
        "committed" => return Ok(Some(job)),
        "ready" | "cancelled" => return Ok(None),
        // Never replay an uncertain commit or expose an empty setup page.
        "importing" => {
            let _ = fs::remove_file(root.join("backup.knock")).await;
            job.status("failed").await?;
            anyhow::bail!("Interrupted OpenWrt restore requires attention in LuCI")
        }
        "blocked" | "failed" => anyhow::bail!("OpenWrt restore requires attention in LuCI"),
        "pending" => {}
        _ => anyhow::bail!("Unexpected OpenWrt restore state"),
    }
    job.status("importing").await?;
    let result = job.import(state).await;
    let _ = fs::remove_file(root.join("backup.knock")).await;
    if let Err(e) = result {
        if fs::try_exists(root.join("existing")).await? {
            tracing::warn!("OpenWrt restore failed, retaining the existing installation");
            job.status("cancelled").await?;
            return Ok(None);
        }
        job.status("failed").await?;
        return Err(e.context("OpenWrt backup import failed"));
    }
    job.status("committed")
        .await
        .context("record restore commit")?;
    Ok(Some(job))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn openwrt_restore_commits_once_across_restarts() {
        let (_dir, state) = super::super::tests::maintenance_test_state().await;
        let job = tempfile::tempdir().unwrap();
        let root = job.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
                .await
                .unwrap();
        }
        let key = "fn_knock:test:restore";
        state
            .storage
            .store
            .set_string_value(key, "before")
            .await
            .unwrap();
        let archive = export_backup_archive(&state).await.unwrap();
        state
            .storage
            .store
            .set_string_value(key, "changed")
            .await
            .unwrap();
        fs::write(root.join("backup.knock"), archive.buffer.into_bytes())
            .await
            .unwrap();
        fs::write(root.join("backend"), "pending").await.unwrap();
        consume_at(&state, root).await.unwrap().unwrap();
        assert!(!root.join("backup.knock").exists());
        assert_eq!(
            state
                .storage
                .store
                .get_string_value(key)
                .await
                .unwrap()
                .unwrap(),
            "before"
        );
        state
            .storage
            .store
            .set_string_value(key, "later")
            .await
            .unwrap();
        consume_at(&state, root)
            .await
            .unwrap()
            .unwrap()
            .ready(&state)
            .await;
        assert!(consume_at(&state, root).await.unwrap().is_none());
        assert_eq!(
            state
                .storage
                .store
                .get_string_value(key)
                .await
                .unwrap()
                .unwrap(),
            "later"
        );
    }

    #[tokio::test]
    async fn failed_or_interrupted_import_never_replays_or_exposes_fresh_setup() {
        let (_dir, state) = super::super::tests::maintenance_test_state().await;
        let job = tempfile::tempdir().unwrap();
        let root = job.path();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root, std::fs::Permissions::from_mode(0o700))
                .await
                .unwrap();
        }
        fs::write(root.join("backend"), "blocked").await.unwrap();
        assert!(consume_at(&state, root).await.is_err());
        let lock = std::fs::File::open(root.join("lock")).unwrap();
        lock.try_lock().unwrap();
        fs::write(root.join("backend"), "pending").await.unwrap();
        assert!(consume_at(&state, root).await.is_err());
        assert_eq!(
            fs::read_to_string(root.join("backend")).await.unwrap(),
            "pending"
        );
        drop(lock);
        for phase in ["pending", "importing"] {
            fs::write(root.join("backup.knock"), "invalid")
                .await
                .unwrap();
            fs::write(root.join("backend"), phase).await.unwrap();
            assert!(consume_at(&state, root).await.is_err());
            assert!(!root.join("backup.knock").exists());
            assert_eq!(
                fs::read_to_string(root.join("backend")).await.unwrap(),
                "failed"
            );
            assert!(consume_at(&state, root).await.is_err());
        }
        fs::write(root.join("existing"), "").await.unwrap();
        fs::write(root.join("backup.knock"), "invalid")
            .await
            .unwrap();
        fs::write(root.join("backend"), "pending").await.unwrap();
        assert!(consume_at(&state, root).await.unwrap().is_none());
        assert_eq!(
            fs::read_to_string(root.join("backend")).await.unwrap(),
            "cancelled"
        );
    }
}
