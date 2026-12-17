use super::*;

#[tokio::test]
async fn matched_session_authority_read_bypasses_the_primary_executor() {
    let (_dir, store) = open_test_store().await;
    let session_id = "typed-mobility-auth-reader";
    let session = new_login_session(session_id, "Auth reader", "192.0.2.90", "test", 3_600);
    store
        .add_session(session_id, &session, 3_600)
        .await
        .expect("seed matched session");

    let manager = store.manager.clone();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let blocker = manager.call(move |_conn| {
        let _ = started_tx.send(());
        release_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|error| {
                crate::storage::storage_error(format!("release auth blocker: {error}"))
            })?;
        Ok(())
    });
    let read = async {
        started_rx.await.expect("primary executor started");
        let loaded = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            store.get_session(session_id),
        )
        .await
        .expect("matched auth read must bypass primary storage")
        .expect("load session")
        .expect("session exists");
        assert_eq!(loaded.ip, session.ip);
        release_tx.send(()).expect("release primary executor");
    };
    let (blocker_result, ()) = tokio::join!(blocker, read);
    blocker_result.expect("primary blocker result");
}

#[tokio::test]
async fn indexed_session_data_survives_backup_restore_and_is_removed_by_clear() {
    let source_dir = tempfile::tempdir().expect("create source temp dir");
    let source = Store::connect(source_dir.path().join("fn-knock.sqlite3"))
        .await
        .expect("open source store");
    let session_id = "typed-mobility-backup";
    let session = new_login_session(
        session_id,
        "Typed mobility backup",
        "192.0.2.91",
        "test",
        3_600,
    );
    source
        .add_session(session_id, &session, 3_600)
        .await
        .expect("seed source session");
    assert!(
        source
            .add_auth_mobility_pending_whitelist(
                session_id,
                "whitelist:backup",
                "fn_knock:test:backup-owner",
                3_600,
            )
            .await
            .expect("seed source pending whitelist")
    );
    let entries = source
        .export_backup_entries_by_prefix_limited("fn_knock:", 1_000_000, |_| true)
        .await
        .expect("export compatibility backup");

    let target_dir = tempfile::tempdir().expect("create target temp dir");
    let target = Store::connect(target_dir.path().join("fn-knock.sqlite3"))
        .await
        .expect("open target store");
    target
        .replace_backup_entries_by_prefix("fn_knock:", &entries, 200)
        .await
        .expect("restore compatibility backup");
    assert!(target.get_session(session_id).await.unwrap().is_some());
    assert_eq!(
        target
            .list_auth_mobility_session_whitelist_ids(session_id)
            .await
            .unwrap(),
        ["whitelist:backup"]
    );
    target.clear_all_keys().await.unwrap();
    assert!(target.get_session(session_id).await.unwrap().is_none());
}

#[tokio::test]
async fn concurrent_mobility_writes_preserve_indexed_rows() {
    const WRITERS: usize = 8;
    const READERS: usize = 4;
    let (_dir, store) = open_test_store().await;
    let start = Arc::new(tokio::sync::Barrier::new(WRITERS + READERS));
    let mut writers = Vec::new();
    for index in 0..WRITERS {
        let writer = store.clone();
        let start = start.clone();
        writers.push(tokio::spawn(async move {
            start.wait().await;
            let session_id = format!("typed-mobility-concurrent-{index}");
            let session = new_login_session(
                &session_id,
                &format!("Concurrent {index}"),
                &format!("192.0.2.{}", index + 100),
                "test",
                3_600,
            );
            writer.add_session(&session_id, &session, 3_600).await?;
            writer
                .add_auth_mobility_pending_whitelist(
                    &session_id,
                    &format!("whitelist:concurrent:{index}"),
                    &format!("fn_knock:test:concurrent-owner:{index}"),
                    3_600,
                )
                .await?;
            writer
                .save_auth_mobility_active_ip_detail(
                    &session_id,
                    &format!("192.0.2.{}", index + 100),
                    index as i64,
                    &json!({ "whitelistRecordId": format!("whitelist:concurrent:{index}") }),
                    3_600,
                )
                .await?;
            Ok::<(), crate::storage::StorageError>(())
        }));
    }
    let mut readers = Vec::new();
    for reader_index in 0..READERS {
        let reader = store.clone();
        let start = start.clone();
        readers.push(tokio::spawn(async move {
            start.wait().await;
            for iteration in 0..16 {
                let session_id = format!(
                    "typed-mobility-concurrent-{}",
                    (reader_index + iteration) % WRITERS
                );
                reader
                    .list_auth_mobility_session_whitelist_ids(&session_id)
                    .await?;
                tokio::task::yield_now().await;
            }
            Ok::<(), crate::storage::StorageError>(())
        }));
    }
    for writer in writers {
        writer.await.expect("join mobility writer").unwrap();
    }
    for reader in readers {
        reader.await.expect("join mobility reader").unwrap();
    }

    assert_eq!(store.list_login_sessions().await.unwrap().len(), WRITERS);
    for index in 0..WRITERS {
        let session_id = format!("typed-mobility-concurrent-{index}");
        let expected = vec![format!("whitelist:concurrent:{index}")];
        assert_eq!(
            store
                .list_auth_mobility_session_whitelist_ids(&session_id)
                .await
                .unwrap(),
            expected
        );
        assert!(store.get_session(&session_id).await.unwrap().is_some());
        assert_eq!(
            store
                .list_auth_mobility_active_ip_details(&session_id)
                .await
                .unwrap()
                .len(),
            1
        );
    }
}

#[tokio::test]
async fn partial_or_stale_publication_never_acknowledges_a_newer_revocation() {
    let (_dir, store) = open_test_store().await;
    let first = store.auth_publication_pending().await.unwrap().unwrap();
    store
        .confirm_auth_publication(first, Some(first), true, false, true)
        .await
        .unwrap();
    assert_eq!(store.auth_publication_pending().await.unwrap(), Some(first));
    assert_eq!(store.pending_auth_barrier().await.unwrap(), None);
    let key = crate::auth_session_keys::session_key("revoke");
    store
        .set_json_value(&key, &json!({"ip":"192.0.2.2"}))
        .await
        .unwrap();
    store.delete_session("revoke").await.unwrap();
    let second = store.auth_publication_pending().await.unwrap().unwrap();
    assert!(second > first);
    store
        .confirm_auth_publication(first, Some(first), true, true, true)
        .await
        .unwrap();
    assert_eq!(store.pending_auth_barrier().await.unwrap(), Some(second));
    assert_eq!(
        store.auth_publication_pending().await.unwrap(),
        Some(second)
    );
    store
        .confirm_auth_publication(second, Some(second), true, true, true)
        .await
        .unwrap();
    assert_eq!(store.auth_publication_pending().await.unwrap(), None);
}
