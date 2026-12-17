use super::*;

/// Offline conversion only. Never overwrite a file or edit the source, even on
/// failure. The caller holds the same lifetime lock used by the service.
pub(crate) fn export_v2_database(source: &Path, destination: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(!destination.try_exists()?, "destination already exists");
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let db =
        rusqlite::Connection::open_with_flags(source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    verify_sqlite_integrity(&db)?;
    let version: i64 = db.query_row("SELECT max(version) FROM schema_migrations", [], |r| {
        r.get(0)
    })?;
    anyhow::ensure!(version == 3, "expected schema v3");
    for migration in SCHEMA_MIGRATIONS {
        let marker: (String, String) = db.query_row(
            "SELECT name,checksum FROM schema_migrations WHERE version=?1",
            [migration.version],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        anyhow::ensure!(
            marker
                == (
                    migration.name.to_string(),
                    migration_checksum(migration.sql)
                ),
            "unexpected migration {}",
            migration.version
        );
    }
    let private = tempfile::tempdir_in(parent)?;
    let path = private.path().join("converted.sqlite3");
    create_consistent_sqlite_backup(&db, &path)?;
    let mut copy = rusqlite::Connection::open(&path)?;
    copy.execute_batch(
        "PRAGMA foreign_keys=ON; PRAGMA journal_mode=DELETE; PRAGMA secure_delete=ON;",
    )?;
    let tx = immediate_transaction(&mut copy)?;
    for prefix in [
        "session:",
        "auth_mobility:",
        "whitelist:auto_owner:",
        "docker_admin:session:",
        "auth:expired_session_cleanup:",
        "auth:subdomain_rule_grant:",
        "auth:subdomain_rule_grant_active:",
        "auth:subdomain_rule_issue_slot:",
        "gateway:trusted-client-ips:runtime",
        "reverse-proxy:trusted-ips:runtime",
        "fnos-share:session:",
        "fnos-share:validation:",
        "passkey:challenge:",
        "passkey:state:",
        "passkey:bind:",
        "oidc:invite:",
        "oidc:state:",
        "oidc:login_error:",
        "ldap:invite:",
        "terminal:session:",
    ] {
        tx.execute(
            "DELETE FROM kv_keys WHERE key GLOB ?1",
            [format!("fn_knock:{prefix}*")],
        )?;
    }
    // Keep manual grants and their indexes, including other grants on the same IP.
    tx.execute_batch("
    CREATE TEMP TABLE revoked(id TEXT PRIMARY KEY);
    INSERT INTO revoked SELECT field FROM kv_hash WHERE key='fn_knock:whitelist:records'
        AND coalesce(json_extract(value,'$.source'),'manual')<>'manual';
    DELETE FROM kv_hash WHERE key IN ('fn_knock:whitelist:records','fn_knock:whitelist:deleted') AND field IN revoked;
    DELETE FROM kv_set WHERE (key GLOB 'fn_knock:whitelist:ip_records:*' OR key='fn_knock:whitelist:cidr_records') AND member IN revoked;
    DELETE FROM kv_set WHERE key='fn_knock:whitelist:ips' AND NOT EXISTS(
        SELECT 1 FROM kv_set idx WHERE idx.key='fn_knock:whitelist:ip_records:'||kv_set.member);
    DELETE FROM kv_zset WHERE key IN ('fn_knock:whitelist:record_order','fn_knock:whitelist:expiry') AND member IN revoked;
    DELETE FROM whitelist_documents WHERE kind='record' AND id IN revoked;
    DELETE FROM whitelist_auto_owner_mappings;
    DELETE FROM whitelist_auto_owner_locks;
    DELETE FROM docker_admin_session_documents;
    DELETE FROM passkey_runtime_capabilities;
    DELETE FROM fnos_share_runtime_capabilities;
    DELETE FROM subdomain_rule_grant_active_entries;
    DELETE FROM subdomain_rule_grants;
    DROP VIEW runtime_strings;
    DROP VIEW runtime_hash;
    DROP TRIGGER auth_record_create;
    DROP TRIGGER auth_record_revoke;
    DROP TRIGGER auth_record_change;
    DROP TABLE auth_sessions;
    DROP TABLE auth_session_ips;
    DROP TABLE auth_bindings;
    DROP TABLE auth_grant_owners;
    DROP TABLE auth_session_events;
    DROP TABLE auth_publish_state;
    DELETE FROM schema_migrations WHERE version=3;")?;
    crate::storage::typed_identity_runtime::TypedIdentityRuntimeRepository::rebuild_from_legacy_tx(
        &tx,
    )?;
    anyhow::ensure!(
        !tx.prepare("PRAGMA foreign_key_check")?.exists([])?,
        "invalid downgraded references"
    );
    tx.commit()?;
    verify_sqlite_integrity(&copy)?;
    copy.close().map_err(|(_, e)| e)?;
    sync_file(&path)?;
    // Same filesystem. A racing destination is never replaced.
    std::fs::hard_link(&path, destination)?;
    sync_directory(parent)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn offline_export_preserves_settings_but_requires_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("new");
        let dst = dir.path().join("old");
        let store = crate::store::Store::connect(&src).await.unwrap();
        drop(store);
        let db = rusqlite::Connection::open(&src).unwrap();
        db.execute_batch(r#"
            INSERT INTO kv_keys VALUES('fn_knock:session:old','string',NULL),('fn_knock:whitelist:records','hash',NULL);
            INSERT INTO auth_sessions(key,value) VALUES ('fn_knock:session:old','{}');
            INSERT INTO kv_hash VALUES ('fn_knock:whitelist:records','a','{"source":"manual"}'),('fn_knock:whitelist:records','b','{"source":"auto"}');
        "#).unwrap();
        let config: String = db
            .query_row("SELECT document_json FROM config_documents", [], |r| {
                r.get(0)
            })
            .unwrap();
        export_v2_database(&src, &dst).unwrap();
        assert!(export_v2_database(&src, &dst).is_err());
        let old = rusqlite::Connection::open(&dst).unwrap();
        assert_eq!(
            old.query_row("SELECT max(version) FROM schema_migrations", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            old.query_row("SELECT document_json FROM config_documents", [], |r| r
                .get::<_, String>(
                0
            ))
            .unwrap(),
            config
        );
        assert_eq!(
            old.query_row(
                "SELECT group_concat(field) FROM kv_hash WHERE key='fn_knock:whitelist:records'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "a"
        );
        assert!(
            !old.prepare("SELECT 1 FROM kv_keys WHERE key GLOB 'fn_knock:session:*'")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert!(
            db.prepare("SELECT 1 FROM auth_sessions")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }
}
