//! One-time v3 upgrade gate, before readers and background writers start.
use super::*;
use crate::storage::{StorageResultExt, migration_error};
use rusqlite::{
    Connection as Db, Transaction, config::DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY as FK,
};

const MARKER: &str = "sqlite.kv_integrity.v1";

pub(super) fn check_installed(conn: &mut Db, path: &Path) -> RedisResult<()> {
    if conn
        .prepare("SELECT 1 FROM storage_meta WHERE key=?1 AND value='ok'")?
        .exists([MARKER])?
    {
        return Ok(());
    }
    upgrade(conn, path, None, |_| Ok(()))
}

fn intact(db: &Db) -> RedisResult<bool> {
    // quick_check misses inconsistent indexes. Some damaged indexes raise
    // SQLITE_CORRUPT instead of returning an integrity_check result row.
    match db.query_row("PRAGMA integrity_check(1)", [], |r| r.get::<_, String>(0)) {
        Ok(result) if result == "ok" => Ok(!db.prepare("PRAGMA foreign_key_check")?.exists([])?),
        Ok(_) => Ok(false),
        Err(e) if e.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseCorrupt) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn upgrade(
    conn: &mut Db,
    path: &Path,
    migration: Option<&SchemaMigration>,
    apply: impl FnOnce(&Transaction<'_>) -> RedisResult<()>,
) -> RedisResult<()> {
    // VACUUM INTO on the healthy path must run outside a transaction.
    // Refuse to apply a decision made before another writer committed.
    let version = conn.pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))?;
    let damaged = !intact(conn).storage_stage("kv.inspect")?;
    if damaged {
        // Never try to salvage unreadable table pages or a broken B-tree.
        verify_sqlite_integrity(conn).storage_stage("kv.structure")?;
        tracing::warn!("SQLite integrity or reference check failed; testing KV recovery");
    } else if let Some(migration) = migration {
        create_migration_backup(conn, path, migration)?;
    }
    let tx = immediate_transaction(conn)?;
    if tx.pragma_query_value(None, "data_version", |r| r.get::<_, i64>(0))? != version {
        return Err(storage_error(
            "database changed during upgrade inspection; retry startup",
        ));
    }
    let mut repaired = None;
    if damaged {
        check_schema(&tx).storage_stage("kv.structure")?;
        let expected = rehearse(path).storage_stage("kv.rehearsal")?;
        let actual = rebuild(&tx).storage_stage("kv.rebuild")?;
        if actual != expected {
            return Err(migration_error("KV repair differed from rehearsal"));
        }
        repaired = Some(actual);
    }
    apply(&tx)?;
    tx.execute(
        "INSERT INTO storage_meta(key,value,updated_at_ms) VALUES(?1,'ok',?2)
        ON CONFLICT(key) DO UPDATE SET value='ok',updated_at_ms=excluded.updated_at_ms",
        params![MARKER, now_ms()],
    )?;
    if damaged && !intact(&tx)? {
        return Err(migration_error("SQLite post-recovery validation failed"));
    }
    tx.commit()?;
    if let Some((duplicates, quarantined)) = repaired {
        tracing::warn!(
            duplicates,
            quarantined,
            "SQLite KV repair committed; original retained in pre-repair backup"
        );
    }
    Ok(())
}

// The caller holds BEGIN IMMEDIATE. A separate reader sees the same committed
// pages (including WAL). VACUUM INTO can fail or change rowids on damaged input.
fn rehearse(path: &Path) -> RedisResult<(i64, i64)> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let source = Db::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let snapshot = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
    source.backup("main", &snapshot, None)?;
    let work = tempfile::tempdir_in(parent)?;
    let trial_path = work.path().join("trial.db");
    std::fs::copy(&snapshot, &trial_path)?;
    let mut trial = Db::open(&trial_path)?;
    trial.pragma_update(None, "foreign_keys", true)?;
    let tx = immediate_transaction(&mut trial)?;
    let counts = rebuild(&tx)?;
    tx.commit()?;
    trial.close().map_err(|(_, e)| e)?;
    work.close()?;
    publish_snapshot(snapshot, path, parent).storage_stage("kv.snapshot")?;
    Ok(counts)
}

fn publish_snapshot(snapshot: tempfile::TempPath, path: &Path, parent: &Path) -> RedisResult<()> {
    // Failed/repeated launches must not accumulate identical full snapshots.
    let hash = file_hash(&snapshot)?;
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".pre-repair.{hash}.bak"));
    let backup = PathBuf::from(name);
    // A matching main file is insufficient if SQLite would replay a sidecar.
    for suffix in ["-wal", "-journal", "-shm"] {
        let mut sidecar = backup.as_os_str().to_owned();
        sidecar.push(suffix);
        match std::fs::symlink_metadata(sidecar) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(_) => return Err(migration_error("unexpected SQLite repair snapshot sidecar")),
        }
    }
    sync_file(&snapshot)?;
    match snapshot.persist_noclobber(&backup) {
        Ok(()) => {}
        Err(e)
            if e.error.kind() == std::io::ErrorKind::AlreadyExists
                && backup.symlink_metadata()?.is_file()
                && file_hash(&backup)? == hash => {}
        Err(e) => return Err(e.error.into()),
    }
    sync_directory(parent)
}

fn file_hash(path: &Path) -> RedisResult<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut std::fs::File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

// The migration checksum covers the original SQL. Compare the live schema
// separately to detect changes after installation. Derive
// the expected tables, constraints, collations and indexes from the same DDL.
// A different collation could merge byte-distinct keys during GROUP BY.
fn check_schema(db: &Db) -> RedisResult<()> {
    fn definitions(db: &Db) -> rusqlite::Result<Vec<(String, Option<String>)>> {
        db.prepare(
            "SELECT name,sql FROM main.sqlite_schema
             WHERE tbl_name COLLATE NOCASE IN ('kv_keys','kv_zset') ORDER BY name",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()
    }
    let reference = Db::open_in_memory()?;
    reference.execute_batch(REDIS_COMPATIBLE_KEYSPACE_SQL)?;
    if definitions(&reference)? != definitions(db)?
        || db
            .prepare(
                "SELECT 1 FROM temp.sqlite_schema
              WHERE tbl_name COLLATE NOCASE IN ('kv_keys','kv_zset')",
            )?
            .exists([])?
    {
        return Err(migration_error(
            "KV recovery blocked by unexpected table, index or trigger definition",
        ));
    }
    Ok(())
}

fn rebuild(tx: &Transaction<'_>) -> RedisResult<(i64, i64)> {
    // SQLite rowid tables can contain NULL even in a TEXT PRIMARY KEY.
    // Reject malformed rows before grouping or applying column affinities.
    if tx
        .prepare(
            "SELECT 1 FROM main.kv_keys NOT INDEXED
         WHERE typeof(key)<>'text' OR length(key)=0 OR instr(key,char(0))<>0
            OR kind NOT IN ('string','hash','list','set','zset','stream')
            OR typeof(expires_at_ms) NOT IN ('integer','null')
         UNION ALL SELECT 1 FROM main.kv_zset NOT INDEXED
         WHERE typeof(key)<>'text' OR length(key)=0 OR instr(key,char(0))<>0
            OR typeof(member)<>'text' OR typeof(score)<>'real'",
        )?
        .exists([])?
    {
        return Err(migration_error(
            "KV recovery blocked by invalid key or value types",
        ));
    }
    // Read only the table B-trees. A key with different kind/TTL or two
    // different scores for a member must never be resolved by picking a winner.
    tx.execute_batch(include_str!("recovery_stage.sql"))?;
    let duplicates = tx.query_row(
        "SELECT (SELECT count(*) FROM kv_keys NOT INDEXED) - count(*) FROM temp.repair_keys",
        [],
        |r| r.get::<_, i64>(0),
    )?;
    if tx
        .prepare("SELECT 1 FROM temp.repair_keys GROUP BY key HAVING count(*)>1")?
        .exists([])?
    {
        return Err(migration_error(
            "KV recovery blocked by conflicting kv_keys types or expirations",
        ));
    }
    tx.execute_batch(
        "CREATE UNIQUE INDEX temp.repair_key ON repair_keys(key);
        CREATE UNIQUE INDEX temp.repair_member ON repair_zset(key,member);",
    )?;
    let (orphans, invalid, wrong_kind): (i64, i64, i64) = tx.query_row(
        "SELECT count(*) FILTER (WHERE k.key IS NULL),
                count(*) FILTER (WHERE k.key IS NULL AND z.key NOT GLOB 'fn_knock:*'),
                count(*) FILTER (WHERE k.kind <> 'zset')
         FROM temp.repair_zset z LEFT JOIN temp.repair_keys k ON k.key=z.key",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if wrong_kind != 0 {
        return Err(migration_error(
            "KV recovery blocked by kv_zset parent type mismatch",
        ));
    }
    if orphans != 0 {
        // A foreign namespace alone is not proof of damage. Require the
        // accompanying duplicate parent observed in the failed v2 upgrade.
        if duplicates != 1
            || orphans != 1
            || invalid != 1
            || tx
                .prepare("SELECT 1 FROM temp.repair_keys WHERE key NOT GLOB 'fn_knock:*'")?
                .exists([])?
        {
            return Err(migration_error(
                "KV recovery blocked by ambiguous kv_zset references",
            ));
        }
        let removed = tx.execute(
            "DELETE FROM temp.repair_zset WHERE NOT EXISTS
                (SELECT 1 FROM temp.repair_keys k WHERE k.key=repair_zset.key)",
            [],
        )?;
        if removed != 1 {
            return Err(migration_error("KV quarantine count mismatch"));
        }
    }
    if duplicates == 0 {
        // Pure index damage needs neither DELETE nor a change to FK enforcement.
        tx.execute_batch("REINDEX main.kv_keys; REINDEX main.kv_zset;")?;
    } else {
        replace_rows(tx)?;
    }
    // The staging tables contain every retained row. rowid lookups avoid
    // trusting the rebuilt indexes for this comparison.
    if tx
        .prepare(include_str!("recovery_mismatch.sql"))?
        .exists([])?
    {
        return Err(migration_error("KV recovery content verification failed"));
    }
    tx.execute_batch("DROP TABLE temp.repair_zset; DROP TABLE temp.repair_keys;")?;
    if !intact(tx)? {
        return Err(migration_error(
            "unresolved SQLite integrity or reference errors after KV rebuild",
        ));
    }
    Ok((duplicates, orphans))
}

fn replace_rows(tx: &Transaction<'_>) -> RedisResult<()> {
    // PRAGMA foreign_keys is a no-op inside a transaction. Switch the
    // connection setting only for the two replacements to prevent CASCADE
    // from deleting unrelated children. Restore it even on statement errors.
    let enabled = tx.db_config(FK)?;
    if tx.set_db_config(FK, false)? {
        return Err(migration_error("cannot isolate KV replacement"));
    }
    let result = tx.execute_batch(include_str!("recovery_replace.sql"));
    if tx.set_db_config(FK, enabled)? != enabled {
        return Err(migration_error(
            "cannot restore SQLite foreign key enforcement",
        ));
    }
    result?;
    Ok(())
}
