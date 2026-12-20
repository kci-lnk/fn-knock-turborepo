SELECT 1 WHERE
    (SELECT count(*) FROM main.kv_keys NOT INDEXED) != (SELECT count(*) FROM temp.repair_keys)
    OR (SELECT count(*) FROM main.kv_zset NOT INDEXED) != (SELECT count(*) FROM temp.repair_zset)
    OR EXISTS (
        SELECT 1 FROM temp.repair_keys s LEFT JOIN main.kv_keys k ON k.rowid=s.rid
        WHERE k.rowid IS NULL OR k.key IS NOT s.key OR k.kind IS NOT s.kind
            OR k.expires_at_ms IS NOT s.expires_at_ms
    )
    OR EXISTS (
        SELECT 1 FROM temp.repair_zset s LEFT JOIN main.kv_zset z ON z.rowid=s.rid
        WHERE z.rowid IS NULL OR z.key IS NOT s.key OR z.member IS NOT s.member OR z.score IS NOT s.score
    );
