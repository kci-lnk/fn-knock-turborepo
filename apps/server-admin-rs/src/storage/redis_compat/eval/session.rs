use super::*;

pub(super) fn renew_session_json_cas_tx(
    tx: &rusqlite::Transaction<'_>,
    keys: &[String],
    argv: &[String],
) -> RedisResult<CmdOutput> {
    let key = arg(keys, 0)?;
    let Some(current_raw) = string_get_tx(tx, key)? else {
        return Ok(CmdOutput::Int(-1));
    };
    if current_raw != *arg(argv, 0)? {
        return Ok(CmdOutput::Int(0));
    }
    let now = now_ms();
    if let Some(deadline) = argv.get(5)
        && now >= parse_i64(deadline)?
    {
        return Err(storage_error("session renewal elapsed before write"));
    }
    let current_expiry = parse_i64(arg(argv, 2)?)?;
    let next_expiry = parse_i64(arg(argv, 3)?)?;
    if current_expiry <= now || next_expiry < current_expiry {
        return Ok(CmdOutput::Int(-1));
    }
    if next_expiry == current_expiry {
        // A browser-cookie refresh must preserve the session and index TTLs.
        write_runtime_string(tx, key, arg(argv, 1)?, true)?;
        return Ok(CmdOutput::Int(1));
    }
    set_string_tx(tx, key, arg(argv, 1)?, Some(next_expiry))?;
    let binding_key = arg(keys, 1)?;
    let session_id = arg(argv, 4)?;
    if let Some(raw) = string_get_tx(tx, binding_key)?
        && let Ok(mut binding) = serde_json::from_str::<Value>(&raw)
        && binding.get("ownerSessionId").and_then(Value::as_str) == Some(session_id)
    {
        binding["expireAt"] = json!(next_expiry.div_euclid(1000));
        set_string_tx(
            tx,
            binding_key,
            &serde_json::to_string(&binding)?,
            Some(next_expiry),
        )?;
    }
    for dependent_key in &keys[2..] {
        // Extend live indexes, without recreating keys whose own TTL elapsed.
        tx.execute(
            "UPDATE kv_keys SET expires_at_ms = ?2
             WHERE key = ?1 AND expires_at_ms > ?3 AND expires_at_ms < ?2",
            params![dependent_key, next_expiry, now],
        )?;
    }
    if let Some(deadline) = argv.get(5)
        && now_ms() >= parse_i64(deadline)?
    {
        return Err(storage_error("session renewal elapsed before commit"));
    }
    Ok(CmdOutput::Int(1))
}
