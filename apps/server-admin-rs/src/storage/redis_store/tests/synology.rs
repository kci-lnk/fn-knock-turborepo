use super::*;

#[tokio::test]
async fn synology_boot_preserves_unchanged_history_and_repairs_drift() {
    let (_dir, store) = open_test_store().await;
    let path = store.path().to_owned();
    let trace = "trc_3f93d40a-89ea-4dbe-a04f-67692778d973";
    for id in ["keep", "repair", "stale", "missing"] {
        let item = json!({"id": id, "trace_id": trace, "happened_at": now_iso()});
        store.append_system_event(&item, 30, 1000).await.unwrap();
        store
            .save_notification_trigger(id, &item, crate::time_utils::now_ms(), 3600, false)
            .await
            .unwrap();
    }
    drop(store);
    // Normalize compatibility TTLs exactly as a regular full rebuild would.
    drop(Store::connect(&path).await.unwrap());
    let db = open_fixture_connection(&path);
    db.execute_batch("
        UPDATE system_event_documents SET trace_id = NULL WHERE id = 'repair';
        UPDATE notification_history_documents SET document_json = '{}' WHERE id = 'repair';
        DELETE FROM system_event_documents WHERE id = 'missing';
        DELETE FROM notification_history_documents WHERE id = 'missing';
        UPDATE kv_keys SET expires_at_ms = 1 WHERE key = 'fn_knock:events:data:stale';
        DELETE FROM kv_zset WHERE key = 'fn_knock:notifications:triggers:index' AND member = 'stale';
    ").unwrap();
    for table in ["system_event_documents", "notification_history_documents"] {
        for operation in ["UPDATE", "DELETE"] {
            db.execute_batch(&format!(
                "CREATE TRIGGER guard_{table}_{operation} BEFORE {operation} ON {table}
                 WHEN OLD.id = 'keep' BEGIN SELECT RAISE(ABORT, 'rewrote unchanged history'); END;"
            ))
            .unwrap();
        }
    }
    drop(Store::connect_for_runtime(&path, "synology").await.unwrap());
    for table in ["system_event_documents", "notification_history_documents"] {
        let ids = db
            .prepare(&format!(
                "SELECT id FROM {table} WHERE trace_id = ?1 ORDER BY id"
            ))
            .unwrap()
            .query_map([trace], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(ids, ["keep", "missing", "repair"]);
    }
    let repaired: String = db
        .query_row(
            "SELECT document_json FROM notification_history_documents WHERE id='repair'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&repaired).unwrap()["id"],
        "repair"
    );
    // Non-DSM runtimes retain the previous delete-and-rebuild path.
    let Err(error) = Store::connect_for_runtime(&path, "fpk").await else {
        panic!("FPK skipped full rebuild");
    };
    assert!(
        error.to_string().contains("rewrote unchanged history"),
        "{error}"
    );
}

#[tokio::test]
async fn synology_reconciliation_rolls_back_partial_history_repairs() {
    let (_dir, store) = open_test_store().await;
    let path = store.path().to_owned();
    for id in ["repair", "stale"] {
        let item = json!({"id": id, "happened_at": now_iso()});
        store.append_system_event(&item, 30, 1000).await.unwrap();
    }
    drop(store);
    let db = open_fixture_connection(&path);
    db.execute_batch(
        "
        UPDATE system_event_documents SET event_json = '{}' WHERE id = 'repair';
        DELETE FROM kv_zset WHERE key = 'fn_knock:events:index' AND member = 'stale';
        CREATE TRIGGER fail_prune BEFORE DELETE ON system_event_documents
          WHEN OLD.id = 'stale' BEGIN SELECT RAISE(ABORT, 'failed stale prune'); END;
    ",
    )
    .unwrap();
    let Err(error) = Store::connect_for_runtime(&path, "synology").await else {
        panic!("stale prune failure was ignored");
    };
    assert!(error.to_string().contains("failed stale prune"), "{error}");
    assert!(!crate::app::is_retryable_synology_error(
        &anyhow::Error::new(error)
    ));
    let value: String = db
        .query_row(
            "SELECT event_json FROM system_event_documents WHERE id = 'repair'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(value, "{}");
    db.execute_batch("DROP TRIGGER fail_prune").unwrap();
    drop(Store::connect_for_runtime(&path, "synology").await.unwrap());
    let value: String = db
        .query_row(
            "SELECT event_json FROM system_event_documents WHERE id = 'repair'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&value).unwrap()["id"],
        "repair"
    );
}

// Compare identical persisted input, without relying on machine-dependent
// timing thresholds. Run with --ignored --nocapture to inspect local timings.
#[tokio::test]
#[ignore = "large Synology cold-start fixture"]
async fn synology_history_startup_write_volume() {
    let (_dir, store) = open_test_store().await;
    let path = store.path().to_owned();
    drop(store);
    let db = open_fixture_connection(&path);
    db.execute_batch(
        "
        CREATE TEMP TABLE ids AS WITH RECURSIVE seq(i) AS
          (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i < 10000)
          SELECT printf('item-%05d',i) AS id, i AS score FROM seq;
    ",
    )
    .unwrap();
    for prefix in ["fn_knock:events", "fn_knock:notifications:triggers"] {
        db.execute_batch(&format!("
            INSERT INTO kv_keys VALUES ('{prefix}:index', 'zset', NULL);
            INSERT INTO kv_zset SELECT '{prefix}:index', id, score FROM ids;
            INSERT INTO kv_keys SELECT '{prefix}:data:' || id, 'string', 4102444800000 FROM ids;
            INSERT INTO kv_strings SELECT '{prefix}:data:' || id, json_object('id',id,'body',hex(zeroblob(128))) FROM ids;
        ")).unwrap();
    }
    drop(db);
    drop(Store::connect(&path).await.unwrap());
    for target in ["synology", "fpk", "synology", "fpk"] {
        let start = std::time::Instant::now();
        let store = Store::connect_for_runtime(&path, target).await.unwrap();
        let elapsed = start.elapsed();
        let changes = store
            .manager
            .call(|db| Ok(db.total_changes()))
            .await
            .unwrap();
        eprintln!("{target}: {elapsed:?}, SQLite row changes: {changes}");
        if target == "synology" {
            assert!(changes < 100);
        } else {
            assert!(changes >= 40000);
        }
    }
}
