use super::*;
use rusqlite::Connection as Db;

fn seed(path: &Path, version: usize) -> Db {
    let mut db = Db::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=DELETE;")
        .unwrap();
    db.execute_batch(SCHEMA_MIGRATIONS_SQL).unwrap();
    for migration in &SCHEMA_MIGRATIONS[..version] {
        run_schema_migration(&mut db, path, migration).unwrap();
    }
    db.execute_batch(
        "
        DELETE FROM storage_meta WHERE key='sqlite.kv_integrity.v1';
        INSERT INTO kv_keys VALUES
          ('fn_knock:keep-A','zset',4102444800000),
          ('fn_knock:keep-B','zset',4102444800000),
          ('fn_knock:config','string',NULL),
          ('fn_knock:session:live','string',4102444800000),
          ('fn_knock:whitelist:records','hash',NULL);
        INSERT INTO kv_zset VALUES('fn_knock:keep-A','metric-A',12.5);
        INSERT INTO kv_strings VALUES('fn_knock:config','saved');
        INSERT INTO kv_hash VALUES('fn_knock:whitelist:records','manual','saved');",
    )
    .unwrap();
    let table = if version == 2 {
        "kv_strings"
    } else {
        "auth_sessions"
    };
    db.execute(
        &format!("INSERT INTO {table}(key,value) VALUES('fn_knock:session:live','{{}}')"),
        [],
    )
    .unwrap();
    db
}

// Damage a single leaf in a closed, disposable database. Updating via SQL
// would update the secondary indexes as well, masking the production failure.
fn damage(path: &Path, object: &str, needle: &[u8]) {
    let db = Db::open(path).unwrap();
    let page: usize = db
        .query_row(
            "SELECT rootpage FROM sqlite_schema WHERE name=?1",
            [object],
            |r| r.get(0),
        )
        .unwrap();
    let size: usize = db.query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap();
    db.close().unwrap();
    let mut bytes = std::fs::read(path).unwrap();
    let leaf = &mut bytes[(page - 1) * size..page * size];
    let pos = leaf
        .windows(needle.len())
        .position(|v| v == needle)
        .unwrap();
    leaf[pos + needle.len() - 1] = if needle.ends_with(b"B") { b'A' } else { b'B' };
    std::fs::write(path, bytes).unwrap();
}

fn orphan(db: &Db, key: &str) {
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    db.execute("INSERT INTO kv_zset VALUES(?1,'unreadable',1.0)", [key])
        .unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON").unwrap();
}

fn open(path: &Path) -> Db {
    let db = Db::open(path).unwrap();
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL;")
        .unwrap();
    db
}

fn backups(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains(".pre-repair."))
        .collect()
}

fn verify(db: &Db) {
    for sql in [
        "SELECT 1 FROM kv_strings WHERE key='fn_knock:config' AND value='saved'",
        "SELECT 1 FROM kv_hash WHERE field='manual' AND value='saved'",
        "SELECT 1 FROM auth_sessions JOIN kv_keys USING(key) WHERE session_id='live' AND expires_at_ms=4102444800000",
        "SELECT 1 FROM kv_zset WHERE member='metric-A' AND score=12.5",
        "SELECT 1 FROM schema_migrations WHERE version=3",
        "SELECT 1 FROM storage_meta WHERE key='sqlite.kv_integrity.v1' AND value='ok'",
    ] {
        assert!(db.prepare(sql).unwrap().exists([]).unwrap(), "{sql}");
    }
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
    assert!(
        !db.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert!(
        db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))
            .unwrap()
    );
}

#[test]
fn repair_v2_duplicate_orphan_and_broken_index_preserves_children_and_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    drop(seed(&p, 2));
    damage(&p, "kv_keys", b"fn_knock:keep-B");
    damage(&p, "idx_kv_zset_score", b"metric-A");
    let mut db = open(&p);
    orphan(&db, "unrecognized-damaged-key");
    verify_sqlite_integrity(&db).unwrap(); // quick_check misses this
    run_schema_migrations(&mut db, &p).unwrap();
    verify(&db);
    assert_eq!(
        db.query_row("SELECT count(*) FROM kv_zset", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    run_schema_migrations(&mut db, &p).unwrap();
    let snapshots = backups(&p);
    assert_eq!(snapshots.len(), 1);
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(&snapshots[0])
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let old = Db::open(&snapshots[0]).unwrap();
    assert_eq!(
        old.query_row(
            "SELECT count(*) FROM kv_keys NOT INDEXED WHERE key='fn_knock:keep-A'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        2
    );
    assert!(
        old.prepare("SELECT 1 FROM kv_zset NOT INDEXED WHERE member='unreadable'")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert!(!sqlite_table_exists(&old, "auth_sessions").unwrap());
    db.execute("DELETE FROM kv_keys WHERE key='fn_knock:session:live'", [])
        .unwrap();
    assert!(
        !db.prepare("SELECT 1 FROM auth_sessions")
            .unwrap()
            .exists([])
            .unwrap()
    );
}

#[test]
fn repair_installed_v3_broken_index_once() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    drop(seed(&p, 3));
    damage(&p, "idx_kv_zset_score", b"metric-A");
    let mut db = open(&p);
    let changes = db.total_changes();
    run_schema_migrations(&mut db, &p).unwrap();
    // REINDEX does not rewrite the base tables. The only DML is the marker.
    assert_eq!(db.total_changes() - changes, 1);
    verify(&db);
    assert_eq!(backups(&p).len(), 1);
    let changes = db.total_changes();
    run_schema_migrations(&mut db, &p).unwrap();
    assert_eq!(db.total_changes(), changes);
}

#[test]
fn repair_rejects_conflicting_expiration_and_business_orphans() {
    for conflict in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.db");
        let mut db = seed(&p, 2);
        if conflict {
            db.execute(
                "UPDATE kv_keys SET expires_at_ms=42 WHERE key='fn_knock:keep-B'",
                [],
            )
            .unwrap();
            drop(db);
            damage(&p, "kv_keys", b"fn_knock:keep-B");
            db = open(&p);
        } else {
            orphan(&db, "fn_knock:whitelist:expiry");
        }
        let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
        assert!(
            err.contains(if conflict { "conflicting" } else { "ambiguous" }),
            "{err}"
        );
        assert!(!err.contains("whitelist"));
        assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
        assert!(backups(&p).is_empty());
        assert_eq!(
            db.query_row("SELECT count(*) FROM kv_keys NOT INDEXED", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            5
        );
    }
}

#[test]
fn repair_rolls_back_with_migration_and_reuses_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    drop(seed(&p, 2));
    damage(&p, "kv_keys", b"fn_knock:keep-B");
    let mut db = open(&p);
    orphan(&db, "invalid");
    db.execute_batch("CREATE TRIGGER stop BEFORE DELETE ON kv_strings BEGIN SELECT raise(ABORT,'interrupted'); END;").unwrap();
    for _ in 0..2 {
        let err = run_schema_migrations(&mut db, &p).unwrap_err();
        assert!(err.to_string().contains("interrupted"), "{err}");
        assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
        assert!(
            db.prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert!(
            db.query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))
                .unwrap()
        );
        assert_eq!(backups(&p).len(), 1);
    }
}

#[test]
fn repair_refuses_unexpected_columns_or_multiple_orphans() {
    for extra in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.db");
        let mut db = seed(&p, 2);
        orphan(&db, "unknown");
        if extra {
            db.execute_batch("ALTER TABLE kv_keys ADD COLUMN other TEXT DEFAULT 'preserve'")
                .unwrap();
        } else {
            orphan(&db, "another");
        }
        let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
        assert!(
            err.contains(if extra {
                "unexpected table"
            } else {
                "ambiguous"
            }),
            "{err}"
        );
        assert!(backups(&p).is_empty());
        assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
    }
}

#[test]
fn repair_never_overwrites_a_mismatched_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    drop(seed(&p, 2));
    damage(&p, "kv_keys", b"fn_knock:keep-B");
    let mut db = open(&p);
    orphan(&db, "unknown");
    // Roll back after publishing a snapshot, then simulate a damaged backup.
    super::super::recovery::upgrade(&mut db, &p, None, |_| Err(storage_error("abort")))
        .unwrap_err();
    let snap = backups(&p).pop().unwrap();
    let sidecar = PathBuf::from(format!("{}-wal", snap.display()));
    std::fs::write(&sidecar, b"stale WAL").unwrap();
    let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
    assert!(err.contains("snapshot sidecar"), "{err}");
    assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
    std::fs::remove_file(sidecar).unwrap();
    std::fs::write(&snap, b"damaged backup").unwrap();
    let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
    assert!(err.contains("kv.snapshot"), "{err}");
    assert_eq!(std::fs::read(snap).unwrap(), b"damaged backup");
    assert!(
        db.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
}

#[test]
fn isolated_unknown_orphan_and_null_parents_cannot_trigger_data_loss() {
    for null_parents in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("state.db");
        let mut db = seed(&p, 2);
        if null_parents {
            db.execute_batch("INSERT INTO kv_keys VALUES(NULL,'zset',NULL),(NULL,'zset',NULL)")
                .unwrap();
        }
        orphan(&db, "legacy");
        let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
        assert!(
            err.contains(if null_parents {
                "invalid key"
            } else {
                "ambiguous"
            }),
            "{err}"
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM kv_keys NOT INDEXED WHERE key IS NULL",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            if null_parents { 2 } else { 0 }
        );
        assert!(
            db.prepare("SELECT 1 FROM kv_zset WHERE key='legacy'")
                .unwrap()
                .exists([])
                .unwrap()
        );
        assert!(backups(&p).is_empty());
        assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
    }
}

#[test]
fn reject_changed_collation_with_unchanged_migration_ledger() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    let db = seed(&p, 2);
    db.execute_batch(
        "
        DROP TABLE kv_zset;
        CREATE TABLE kv_zset (
          key TEXT NOT NULL REFERENCES kv_keys(key) ON DELETE CASCADE,
          member TEXT COLLATE NOCASE NOT NULL,
          score REAL NOT NULL,
          PRIMARY KEY(key, member)
        );
        CREATE INDEX idx_kv_zset_score ON kv_zset(key, score, member);
        INSERT INTO kv_zset VALUES('fn_knock:keep-A','metric-A',12.5);",
    )
    .unwrap();
    drop(db);
    damage(&p, "idx_kv_zset_score", b"metric-A");
    let mut db = open(&p);
    let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
    assert!(err.contains("unexpected table"), "{err}");
    assert!(backups(&p).is_empty());
    assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
}

#[test]
fn damaged_index_does_not_authorize_removing_a_business_orphan() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    drop(seed(&p, 2));
    damage(&p, "kv_keys", b"fn_knock:keep-B");
    let mut db = open(&p);
    orphan(&db, "fn_knock:whitelist:expiry");
    let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
    assert!(err.contains("ambiguous"), "{err}");
    assert!(
        db.prepare("SELECT 1 FROM kv_zset WHERE key='fn_knock:whitelist:expiry'")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert!(backups(&p).is_empty());
    assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
}

#[test]
fn repair_rejects_a_zset_with_a_non_zset_owner() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    let db = seed(&p, 2);
    db.execute(
        "INSERT INTO kv_zset VALUES ('fn_knock:config','foreign',1)",
        [],
    )
    .unwrap();
    drop(db);
    damage(&p, "kv_keys", b"fn_knock:keep-B");
    let mut db = open(&p);
    let err = run_schema_migrations(&mut db, &p).unwrap_err().to_string();
    assert!(err.contains("parent type mismatch"), "{err}");
    assert!(backups(&p).is_empty());
    assert!(!sqlite_table_exists(&db, "auth_sessions").unwrap());
}

#[tokio::test]
async fn installed_upgrade_with_wal_restores_runtime_settings() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("state.db");
    drop(seed(&p, 2));
    damage(&p, "kv_keys", b"fn_knock:keep-B");
    let writer = open(&p);
    orphan(&writer, "foreign-orphan");
    writer
        .execute(
            "INSERT INTO kv_keys VALUES('fn_knock:wal','string',NULL)",
            [],
        )
        .unwrap();
    writer
        .execute("INSERT INTO kv_strings VALUES('fn_knock:wal','latest')", [])
        .unwrap();
    let manager = ConnectionManager::open(&p).await.unwrap();
    manager
        .call(|db| {
            verify(db);
            assert_eq!(
                db.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))?,
                1
            );
            assert!(
                db.prepare("SELECT 1 FROM kv_strings WHERE key='fn_knock:wal' AND value='latest'")?
                    .exists([])?
            );
            Ok(())
        })
        .await
        .unwrap();
    let before = Db::open(backups(&p).pop().unwrap()).unwrap();
    assert!(
        before
            .prepare("SELECT 1 FROM kv_strings WHERE key='fn_knock:wal' AND value='latest'")
            .unwrap()
            .exists([])
            .unwrap()
    );
}
