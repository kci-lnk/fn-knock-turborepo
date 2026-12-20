DELETE FROM main.kv_zset;
DELETE FROM main.kv_keys;
INSERT INTO main.kv_keys(rowid,key,kind,expires_at_ms)
    SELECT rid,key,kind,expires_at_ms FROM temp.repair_keys;
INSERT INTO main.kv_zset(rowid,key,member,score)
    SELECT rid,key,member,score FROM temp.repair_zset;
