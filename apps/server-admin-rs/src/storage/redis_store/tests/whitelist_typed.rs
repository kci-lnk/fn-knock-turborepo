use super::*;

#[tokio::test]
async fn whitelist_record_writes_keep_typed_shadow_in_the_same_transaction() {
    let (_dir, store) = open_test_store().await;
    let record = WhitelistRecord {
        id: "whitelist:typed-shadow".to_string(),
        ip: "192.0.2.10".to_string(),
        target_type: "ip".to_string(),
        expire_at: Some(9_999_999_999),
        source: "manual".to_string(),
        created_at: 123,
        status: "active".to_string(),
        comment: None,
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };

    store
        .insert_whitelist_record(&record)
        .await
        .expect("insert dual-written whitelist record");
    assert_eq!(store.typed.typed_whitelist.count().await.unwrap(), 1);
    let typed = store
        .typed
        .typed_whitelist
        .load_one("record", &record.id)
        .await
        .unwrap()
        .expect("typed whitelist record");
    assert_eq!(typed.document_json, serde_json::to_string(&record).unwrap());
    assert_eq!(typed.sort_score, record.created_at);
    assert_eq!(typed.expires_at, record.expire_at);
    assert_eq!(typed.status, "active");

    let updated = store
        .update_whitelist_comment(&record.id, "updated".to_string())
        .await
        .expect("update comment")
        .expect("updated record");
    let typed = store
        .typed
        .typed_whitelist
        .load_one("record", &record.id)
        .await
        .unwrap()
        .expect("updated typed record");
    assert_eq!(
        typed.document_json,
        serde_json::to_string(&updated).unwrap()
    );

    store
        .delete_whitelist_record(&record.id)
        .await
        .expect("delete record")
        .expect("deleted record");
    assert!(
        store
            .typed
            .typed_whitelist
            .load_one("record", &record.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .get_whitelist_record(&record.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn typed_whitelist_record_mismatch_falls_back_and_repairs_primary() {
    let (_dir, store) = open_test_store().await;
    let record = WhitelistRecord {
        id: "whitelist:typed-primary-repair".to_string(),
        ip: "192.0.2.20".to_string(),
        target_type: "ip".to_string(),
        expire_at: None,
        source: "manual".to_string(),
        created_at: 321,
        status: "active".to_string(),
        comment: Some("legacy authoritative".to_string()),
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };
    store
        .insert_whitelist_record(&record)
        .await
        .expect("insert whitelist record");

    let mut divergent = record.clone();
    divergent.comment = Some("typed divergence".to_string());
    let divergent_json = serde_json::to_string(&divergent).unwrap();
    let record_id = record.id.clone();
    store
        .manager
        .call(move |conn| {
            conn.execute(
                "UPDATE whitelist_documents SET document_json = ?1 WHERE kind = 'record' AND id = ?2",
                tokio_rusqlite::rusqlite::params![divergent_json, record_id],
            )?;
            Ok(())
        })
        .await
        .expect("inject typed divergence");

    let listed = store
        .list_whitelist_records()
        .await
        .expect("fallback to legacy whitelist list");
    assert_eq!(listed, vec![record.clone()]);
    assert_eq!(store.typed_whitelist_shadow_mismatch_count(), 1);
    let repaired = store
        .typed
        .typed_whitelist
        .load_one("record", &record.id)
        .await
        .unwrap()
        .expect("repaired typed record");
    assert_eq!(
        repaired.document_json,
        serde_json::to_string(&record).unwrap()
    );

    let listed_again = store
        .list_whitelist_records()
        .await
        .expect("read repaired typed primary");
    assert_eq!(listed_again, vec![record]);
    assert_eq!(store.typed_whitelist_shadow_mismatch_count(), 1);
}

#[tokio::test]
async fn corrupt_typed_whitelist_record_falls_back_without_expanding_authorization() {
    let (_dir, store) = open_test_store().await;
    let record = WhitelistRecord {
        id: "whitelist:typed-primary-corrupt".to_string(),
        ip: "198.51.100.20".to_string(),
        target_type: "ip".to_string(),
        expire_at: None,
        source: "manual".to_string(),
        created_at: 654,
        status: "active".to_string(),
        comment: None,
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };
    store
        .insert_whitelist_record(&record)
        .await
        .expect("insert whitelist record");
    let record_id = record.id.clone();
    store
        .manager
        .call(move |conn| {
            conn.execute(
                "UPDATE whitelist_documents SET document_json = '{\"unexpected\":true}' WHERE kind = 'record' AND id = ?1",
                [record_id],
            )?;
            Ok(())
        })
        .await
        .expect("corrupt typed document");

    assert_eq!(
        store
            .get_whitelist_record(&record.id)
            .await
            .expect("fallback to legacy record"),
        Some(record.clone())
    );
    assert_eq!(store.typed_whitelist_shadow_mismatch_count(), 1);
    assert_eq!(
        store
            .get_whitelist_record(&record.id)
            .await
            .expect("read repaired record"),
        Some(record)
    );
    assert_eq!(store.typed_whitelist_shadow_mismatch_count(), 1);
}

#[tokio::test]
async fn typed_only_whitelist_record_is_never_used_for_authorization() {
    let (_dir, store) = open_test_store().await;
    let typed_only = WhitelistRecord {
        id: "whitelist:typed-only".to_string(),
        ip: "203.0.113.99".to_string(),
        target_type: "ip".to_string(),
        expire_at: None,
        source: "manual".to_string(),
        created_at: 777,
        status: "active".to_string(),
        comment: None,
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };
    let typed_json = serde_json::to_string(&typed_only).unwrap();
    let typed_id = typed_only.id.clone();
    store
        .manager
        .call(move |conn| {
            conn.execute(
                "INSERT INTO whitelist_documents(kind, id, document_json, sort_score, expires_at, status, updated_at_ms)
                 VALUES ('record', ?1, ?2, 777, NULL, 'active', 777)",
                tokio_rusqlite::rusqlite::params![typed_id, typed_json],
            )?;
            Ok(())
        })
        .await
        .expect("inject typed-only authorization record");

    assert!(
        store
            .list_whitelist_records()
            .await
            .expect("compare typed-only record against legacy keyspace")
            .is_empty()
    );
    assert_eq!(store.typed_whitelist_shadow_mismatch_count(), 1);
    assert!(
        store
            .typed
            .typed_whitelist
            .load_one("record", &typed_only.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn typed_whitelist_primary_keeps_pending_records_out_of_authorization_lists() {
    let (_dir, store) = open_test_store().await;
    let pending = WhitelistRecord {
        id: "whitelist:typed-pending".to_string(),
        ip: "203.0.113.20".to_string(),
        target_type: "ip".to_string(),
        expire_at: Some(9_999_999_999),
        source: "auto".to_string(),
        created_at: 987,
        status: "pending".to_string(),
        comment: None,
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };
    store
        .insert_whitelist_record(&pending)
        .await
        .expect("insert pending whitelist record");

    assert!(
        store
            .list_whitelist_records()
            .await
            .expect("list authorization records")
            .is_empty()
    );
    assert_eq!(
        store
            .get_whitelist_record(&pending.id)
            .await
            .expect("load pending record for promotion"),
        Some(pending)
    );
    assert_eq!(store.typed_whitelist_shadow_mismatch_count(), 0);
}

#[tokio::test]
async fn typed_whitelist_region_mismatch_falls_back_and_repairs_primary() {
    let (_dir, store) = open_test_store().await;
    let region = WhitelistRegionGroupRecord {
        id: "whitelist-region:typed-primary-repair".to_string(),
        regions: vec![WhitelistRegionInput {
            province: "广东".to_string(),
            query_city: None,
            operator: None,
        }],
        cidrs: vec!["192.0.2.0/24".to_string()],
        policy_id: String::new(),
        policy: None,
        source_cidr_count: 1,
        range_count: 1,
        expire_at: None,
        source: "manual".to_string(),
        created_at: 741,
        updated_at: 741,
        status: "active".to_string(),
        comment: Some("legacy authoritative".to_string()),
    };
    store
        .insert_whitelist_region_group(&region)
        .await
        .expect("insert whitelist region");

    let mut divergent = region.clone();
    divergent.comment = Some("typed divergence".to_string());
    let divergent_json = serde_json::to_string(&divergent).unwrap();
    let region_id = region.id.clone();
    store
        .manager
        .call(move |conn| {
            conn.execute(
                "UPDATE whitelist_documents SET document_json = ?1 WHERE kind = 'region' AND id = ?2",
                tokio_rusqlite::rusqlite::params![divergent_json, region_id],
            )?;
            Ok(())
        })
        .await
        .expect("inject typed region divergence");

    assert_eq!(
        store
            .list_whitelist_region_groups()
            .await
            .expect("fallback to legacy region list"),
        vec![region.clone()]
    );
    assert_eq!(store.typed_whitelist_shadow_mismatch_count(), 1);
    let repaired = store
        .typed
        .typed_whitelist
        .load_one("region", &region.id)
        .await
        .unwrap()
        .expect("repaired typed region");
    assert_eq!(
        repaired.document_json,
        serde_json::to_string(&region).unwrap()
    );
}

#[tokio::test]
async fn typed_whitelist_failure_rolls_back_compatibility_indexes() {
    let (_dir, store) = open_test_store().await;
    store
        .manager
        .call(|conn| {
            conn.execute("DROP TABLE whitelist_documents", [])?;
            Ok(())
        })
        .await
        .expect("remove typed table");
    let record = WhitelistRecord {
        id: "whitelist:typed-rollback".to_string(),
        ip: "192.0.2.11".to_string(),
        target_type: "ip".to_string(),
        expire_at: None,
        source: "manual".to_string(),
        created_at: 456,
        status: "active".to_string(),
        comment: None,
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };

    store
        .insert_whitelist_record(&record)
        .await
        .expect_err("typed write failure must abort compatibility write");
    let mut conn = store.conn();
    let stored: Option<String> = conn.hget(WHITELIST_RECORDS, &record.id).await.unwrap();
    assert!(stored.is_none());
    let ordered: Vec<String> = conn.zrevrange(WHITELIST_RECORD_ORDER, 0, -1).await.unwrap();
    assert!(!ordered.contains(&record.id));
    let indexed: Vec<String> = conn
        .smembers(whitelist_ip_records_key(&record.ip))
        .await
        .unwrap();
    assert!(!indexed.contains(&record.id));
}

#[tokio::test]
async fn typed_whitelist_rebuilds_after_legacy_backup_restore_and_reopen() {
    let source_dir = tempfile::tempdir().expect("create source temp dir");
    let source_path = source_dir.path().join("fn-knock.sqlite3");
    let source = Store::connect(&source_path)
        .await
        .expect("open source store");
    let record = WhitelistRecord {
        id: "whitelist:restored-shadow".to_string(),
        ip: "192.0.2.12".to_string(),
        target_type: "ip".to_string(),
        expire_at: None,
        source: "manual".to_string(),
        created_at: 789,
        status: "active".to_string(),
        comment: Some("restored".to_string()),
        ip_location: None,
        resolved_targets: None,
        check_interval_minutes: None,
        last_checked_at: None,
        last_resolved_at: None,
        resolve_status: None,
        resolve_message: None,
    };
    source
        .insert_whitelist_record(&record)
        .await
        .expect("seed source whitelist");
    let entries = source
        .export_backup_entries_by_prefix_limited("fn_knock:whitelist:", 1_000_000, |_| true)
        .await
        .expect("export whitelist entries");
    assert!(!entries.is_empty());

    let target_dir = tempfile::tempdir().expect("create target temp dir");
    let target_path = target_dir.path().join("fn-knock.sqlite3");
    let target = Store::connect(&target_path)
        .await
        .expect("open target store");
    target
        .replace_backup_entries_by_prefix("fn_knock:", &entries, 200)
        .await
        .expect("restore whitelist entries");
    let typed = target
        .typed
        .typed_whitelist
        .load_one("record", &record.id)
        .await
        .unwrap()
        .expect("restored typed whitelist");
    assert_eq!(typed.document_json, serde_json::to_string(&record).unwrap());
    drop(target);

    // Reopening represents a newer binary reconciling writes made by a 2.x
    // binary that only knew the compatibility keyspace.
    let mut legacy = record.clone();
    legacy.comment = Some("legacy rewrite".to_string());
    let mut connection = redis::ConnectionManager::open(&target_path)
        .await
        .expect("open compatibility connection");
    let _: () = redis::cmd("HSET")
        .arg(WHITELIST_RECORDS)
        .arg(&record.id)
        .arg(serde_json::to_string(&legacy).unwrap())
        .query_async(&mut connection)
        .await
        .expect("simulate legacy whitelist rewrite");
    drop(connection);

    let reopened = Store::connect(&target_path)
        .await
        .expect("reopen upgraded store");
    let typed = reopened
        .typed
        .typed_whitelist
        .load_one("record", &record.id)
        .await
        .unwrap()
        .expect("reconciled typed whitelist");
    assert_eq!(typed.document_json, serde_json::to_string(&legacy).unwrap());
}
