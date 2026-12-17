use super::*;

#[test]
fn v3_preserves_live_ids_and_ttls_without_trusting_the_old_aggregate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v2.sqlite3");
    let mut conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL;")
        .unwrap();
    conn.execute_batch(SCHEMA_MIGRATIONS_SQL).unwrap();
    for migration in &SCHEMA_MIGRATIONS[..2] {
        run_schema_migration(&mut conn, &path, migration).unwrap();
    }
    conn.execute_batch(r#"
        INSERT INTO kv_keys VALUES ('fn_knock:session:live','string',4102444800000),
        ('fn_knock:session:expired','string',1),
        ('fn_knock:auth_mobility:binding:proxy-session:hash','string',4102444800000),
        ('fn_knock:auth_mobility:active_ip_details:live','hash',4102444800000),
        ('fn_knock:auth_mobility:session_mutation_lock:live','string',NULL);
        INSERT INTO kv_strings VALUES ('fn_knock:session:live','{"ip":"2001:0db8::1","credentialId":"c"}'),
        ('fn_knock:session:expired','{}'),
        ('fn_knock:auth_mobility:binding:proxy-session:hash','{"ownerSessionId":"live"}');
        INSERT INTO kv_hash VALUES ('fn_knock:auth_mobility:active_ip_details:live','legacy','{"ip":"192.0.2.1","lastSeenAt":22}');
        CREATE TABLE mobility_session_aggregates(id TEXT);
        INSERT INTO mobility_session_aggregates VALUES('phantom');
        CREATE TRIGGER interrupt_migration BEFORE DELETE ON kv_strings BEGIN SELECT raise(ABORT,'interrupted'); END;
    "#).unwrap();
    assert!(run_schema_migrations(&mut conn, &path).is_err());
    assert!(!sqlite_table_exists(&conn, "auth_sessions").unwrap());
    assert!(sqlite_table_exists(&conn, "mobility_session_aggregates").unwrap());
    conn.execute_batch("DROP TRIGGER interrupt_migration")
        .unwrap();
    run_schema_migrations(&mut conn, &path).unwrap();
    run_schema_migrations(&mut conn, &path).unwrap();
    assert!(!sqlite_table_exists(&conn, "mobility_session_aggregates").unwrap());
    assert_eq!(conn.query_row("SELECT group_concat(session_id) FROM auth_sessions JOIN kv_keys USING(key) WHERE expires_at_ms>?1",[now_ms()],|r|r.get::<_,String>(0)).unwrap(),"live");
    assert_eq!(conn.query_row("SELECT expires_at_ms FROM auth_sessions JOIN kv_keys USING(key) WHERE ip='2001:db8::1'",[],|r|r.get::<_,i64>(0)).unwrap(),4102444800000);
    for sql in [
        "SELECT 1 FROM auth_bindings WHERE owner='live'",
        "SELECT 1 FROM auth_session_ips WHERE ip='192.0.2.1' AND last_seen=22",
    ] {
        assert!(conn.prepare(sql).unwrap().exists([]).unwrap());
        let plan: String = conn
            .query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [], |row| row.get(3))
            .unwrap();
        assert!(plan.contains("SEARCH"), "{plan}");
    }
    assert!(
        !conn
            .prepare("SELECT 1 FROM kv_strings WHERE key GLOB 'fn_knock:session:*'")
            .unwrap()
            .exists([])
            .unwrap()
    );
    conn.execute_batch("DELETE FROM kv_keys WHERE key='fn_knock:session:live'")
        .unwrap();
    assert!(
        !conn
            .prepare("SELECT 1 FROM auth_sessions WHERE session_id='live'")
            .unwrap()
            .exists([])
            .unwrap()
    );
    assert!(
        !conn
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap()
    );
}
