CREATE TEMP TABLE repair_keys AS
    SELECT min(rowid) AS rid, key, kind, expires_at_ms
    FROM main.kv_keys NOT INDEXED GROUP BY key,kind,expires_at_ms;
CREATE TEMP TABLE repair_zset AS
    SELECT rowid AS rid, key, member, score FROM main.kv_zset NOT INDEXED;
