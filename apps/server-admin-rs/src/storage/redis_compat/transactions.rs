use super::*;

pub(super) fn execute_pipeline_commands_tx(
    tx: &rusqlite::Transaction<'_>,
    commands: Vec<CommandSpec>,
) -> RedisResult<Vec<CmdOutput>> {
    let sync_mobility = commands
        .iter()
        .fold(TypedMobilitySyncScope::None, |scope, command| {
            scope.merge(command_typed_mobility_scope(command))
        });
    let mut outputs = Vec::new();
    for command in commands {
        let ignore = command.ignore;
        let output = execute_command_tx(tx, command)?;
        if !ignore {
            outputs.push(output);
        }
    }
    sync_typed_mobility_tx(tx, sync_mobility)?;
    Ok(outputs)
}

/// Compares one compatibility hash field inside a caller-owned transaction.
///
/// The transaction must use `IMMEDIATE` behavior when the result guards a
/// subsequent write. That prevents another connection from changing the
/// compatibility keyspace between this comparison and the caller's commit.
pub(crate) fn hash_field_matches_in_transaction<F>(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    field: &str,
    matches: F,
) -> RedisResult<bool>
where
    F: FnOnce(Option<&str>) -> bool,
{
    purge_expired_tx(tx, key)?;
    let current = tx
        .query_row(
            "SELECT value FROM runtime_hash WHERE key = ?1 AND field = ?2",
            params![key, field],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(matches(current.as_deref()))
}

/// Reads a complete compatibility hash inside a caller-owned transaction.
/// Expired keys are removed before the snapshot is returned, matching the
/// public compatibility API.
pub(crate) fn hash_entries_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
) -> RedisResult<Vec<(String, String)>> {
    purge_expired_tx(tx, key)?;
    if key_kind_tx(tx, key)? != Some("hash".to_string()) {
        return Ok(Vec::new());
    }
    let mut statement =
        tx.prepare("SELECT field, value FROM runtime_hash WHERE key = ?1 ORDER BY field")?;
    let rows = statement.query_map([key], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Executes one Redis-compatible command inside a caller-owned SQLite
/// transaction. Domain repositories use this to dual-write typed tables and
/// the 2.x compatibility keyspace atomically.
pub(crate) fn execute_command_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    name: &str,
    args: Vec<String>,
) -> RedisResult<CmdOutput> {
    let command = CommandSpec {
        name: name.to_ascii_uppercase(),
        args,
        ignore: false,
    };
    let sync_mobility = command_typed_mobility_scope(&command);
    let output = execute_command_tx(tx, command)?;
    sync_typed_mobility_tx(tx, sync_mobility)?;
    Ok(output)
}

pub(crate) fn hash_value_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    field: &str,
) -> RedisResult<Option<String>> {
    purge_expired_tx(tx, key)?;
    if key_kind_tx(tx, key)?.as_deref() != Some("hash") {
        return Ok(None);
    }
    tx.query_row(
        "SELECT value FROM runtime_hash WHERE key=?1 AND field=?2",
        params![key, field],
        |row| row.get(0),
    )
    .optional()
    .map_err(Into::into)
}

/// Equivalent to ZREVRANGE followed by HMGET. Preserve missing members so
/// the caller can remove stale index entries before releasing the transaction.
pub(crate) fn ordered_hash_entries_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    order: &str,
    key: &str,
) -> RedisResult<Vec<(String, Option<String>)>> {
    purge_expired_tx(tx, order)?;
    purge_expired_tx(tx, key)?;
    let mut stmt = tx.prepare(&format!(
        "SELECT z.member,h.value FROM kv_zset z
        LEFT JOIN {} h ON h.key=?1 AND h.field=z.member
        WHERE z.key=?2 ORDER BY z.score DESC,z.member DESC",
        hash_table(key)
    ))?;
    let rows = stmt.query_map(params![key, order], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub(crate) fn set_members_in_transaction(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
) -> RedisResult<Vec<String>> {
    purge_expired_tx(tx, key)?;
    query_strings(tx, "SELECT member FROM kv_set WHERE key=?1", &[&key])
}

pub(crate) fn update_existing_string_tx(
    tx: &rusqlite::Transaction<'_>,
    key: &str,
    value: &str,
) -> RedisResult<()> {
    if write_runtime_string(tx, key, value, true)? != 1 {
        return Err(storage_error("missing string during transactional update"));
    }
    Ok(())
}
