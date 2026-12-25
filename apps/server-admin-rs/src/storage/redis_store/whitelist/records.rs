use super::*;
use crate::storage::StorageResult;
use tokio_rusqlite::rusqlite::Transaction;

fn rebuild_documents_tx(tx: &Transaction<'_>) -> StorageResult<()> {
    let records = redis::hash_entries_in_transaction(tx, WHITELIST_RECORDS)?;
    let regions = redis::hash_entries_in_transaction(tx, WHITELIST_REGION_GROUP_RECORDS)?;
    let mut documents = Vec::with_capacity(records.len() + regions.len());
    for (field, raw) in records {
        let Some(record) = deserialize_whitelist_record(&raw) else {
            continue;
        };
        if record.id == field {
            documents.push(typed_whitelist_record(&record)?);
        }
    }
    for (field, raw) in regions {
        let Some(region) = deserialize_whitelist_region_group(&raw) else {
            continue;
        };
        if region.id == field {
            documents.push(typed_whitelist_region(&region)?);
        }
    }
    TypedWhitelistRepository::replace_all_tx(tx, &documents)?;
    Ok(())
}

impl Store {
    pub(crate) async fn rebuild_typed_whitelist_from_legacy(&self) -> StorageResult<()> {
        self.typed
            .typed_whitelist
            .transaction(rebuild_documents_tx)
            .await
    }

    // The compatibility data is authoritative. A failed legacy read must
    // abort the transaction, never authorize from the typed copy alone.
    pub(super) async fn whitelist_snapshot<T: PartialEq + Send + 'static>(
        &self,
        label: &'static str,
        read: impl FnOnce(&Transaction<'_>) -> StorageResult<(StorageResult<T>, T)> + Send + 'static,
    ) -> StorageResult<T> {
        let shadow = self.typed_whitelist_shadow.clone();
        self.typed
            .typed_whitelist
            .transaction(move |tx| {
                let (typed, legacy) = read(tx).inspect_err(|error| {
                    if shadow.mark_mismatch() {
                        tracing::warn!(label, %error, "legacy whitelist comparison failed");
                    }
                })?;
                let reason = match typed {
                    Ok(value) if value == legacy => {
                        if shadow.mark_healthy() {
                            tracing::info!("typed whitelist document comparison recovered");
                        }
                        return Ok(value);
                    }
                    Ok(_) => format!("typed whitelist {label} differs from legacy keyspace"),
                    Err(error) => format!("typed whitelist {label} read failed: {error}"),
                };
                if shadow.mark_mismatch() {
                    tracing::warn!(%reason, "typed whitelist document comparison failed");
                }
                rebuild_documents_tx(tx)?;
                Ok(legacy)
            })
            .await
    }

    #[cfg(test)]
    pub(crate) fn typed_whitelist_shadow_mismatch_count(&self) -> u64 {
        self.typed_whitelist_shadow.mismatch_count()
    }

    pub async fn get_whitelist_record(&self, id: &str) -> StorageResult<Option<WhitelistRecord>> {
        let id = id.to_owned();
        self.whitelist_snapshot("record", move |tx| {
            let typed = TypedWhitelistRepository::load_one_tx(tx, "record", &id)
                .and_then(|doc| doc.map(whitelist_record_from_typed).transpose());
            let legacy = redis::hash_value_in_transaction(tx, WHITELIST_RECORDS, &id)?
                .as_deref()
                .and_then(deserialize_whitelist_record)
                .filter(|row| row.id == id);
            Ok((typed, legacy))
        })
        .await
    }

    pub async fn list_whitelist_records(&self) -> StorageResult<Vec<WhitelistRecord>> {
        self.whitelist_snapshot("record list", |tx| {
            let typed = TypedWhitelistRepository::load_kind_tx(tx, "record").and_then(|docs| {
                let mut rows = docs
                    .into_iter()
                    .map(whitelist_record_from_typed)
                    .collect::<StorageResult<Vec<_>>>()?;
                rows.retain(WhitelistRecord::is_active);
                Ok(rows)
            });
            Ok((typed, Self::list_whitelist_records_legacy_tx(tx)?))
        })
        .await
    }

    fn list_whitelist_records_legacy_tx(
        tx: &Transaction<'_>,
    ) -> StorageResult<Vec<WhitelistRecord>> {
        let entries = redis::ordered_hash_entries_in_transaction(
            tx,
            WHITELIST_RECORD_ORDER,
            WHITELIST_RECORDS,
        )?;
        if entries.is_empty() {
            return Self::rebuild_whitelist_indexes_tx(tx);
        }
        let mut records = Vec::new();
        let mut stale_ids = Vec::new();
        let mut stale_ip_targets = BTreeSet::new();
        for (id, raw) in entries {
            let Some(raw) = raw else {
                stale_ids.push(id);
                continue;
            };
            let Some(record) = deserialize_whitelist_record(&raw).filter(|row| row.id == id) else {
                stale_ids.push(id);
                continue;
            };
            if record.is_active() {
                records.push(record);
            } else if record.status == "pending" {
                // Pending login/mobility grants are intentionally invisible to
                // authorization compilers, but their indexes must remain in
                // place so the live-session transaction can promote them.
                continue;
            } else {
                for target in whitelist_stale_ip_index_targets(&record) {
                    stale_ip_targets.insert(target);
                }
                stale_ids.push(id);
            }
        }
        if !stale_ids.is_empty() {
            let mut pipe = redis::pipe();
            pipe.zrem(WHITELIST_RECORD_ORDER, stale_ids.clone())
                .ignore();
            pipe.zrem(WHITELIST_EXPIRY, stale_ids.clone()).ignore();
            pipe.srem(WHITELIST_CIDR_RECORDS, stale_ids.clone())
                .ignore();
            for ip in stale_ip_targets {
                pipe.srem(whitelist_ip_records_key(&ip), stale_ids.clone())
                    .ignore();
            }
            pipe.query_in_transaction::<()>(tx)?;
        }
        records.sort_by_key(|record| std::cmp::Reverse(record.created_at));
        Ok(records)
    }

    pub async fn insert_whitelist_record(
        &self,
        record: &WhitelistRecord,
    ) -> crate::storage::StorageResult<()> {
        let pipe = Self::whitelist_insert_pipeline(record)?;
        self.execute_typed_whitelist_pipeline(
            TypedWhitelistMutation::Upsert(typed_whitelist_record(record)?),
            pipe,
        )
        .await
    }

    fn whitelist_insert_pipeline(record: &WhitelistRecord) -> StorageResult<redis::Pipeline> {
        let mut pipe = redis::pipe();
        pipe.hset(
            WHITELIST_RECORDS,
            &record.id,
            serde_json::to_string(record)?,
        )
        .ignore();
        pipe.zadd(WHITELIST_RECORD_ORDER, &record.id, record.created_at)
            .ignore();
        if let Some(expire_at) = record.expire_at {
            pipe.zadd(WHITELIST_EXPIRY, &record.id, expire_at).ignore();
        }
        queue_whitelist_indexes(&mut pipe, record);
        Ok(pipe)
    }

    // The session and both ownership links must still be live at the same
    // write boundary as the pending -> active transition.
    pub(crate) async fn promote_pending_whitelist_record(
        &self,
        session_id: &str,
        owner_record_key: &str,
        mut expected: WhitelistRecord,
    ) -> StorageResult<Option<WhitelistRecord>> {
        let session_key = crate::auth_session_keys::session_key(session_id);
        let pending_key = auth_mobility_session_pending_whitelist_key(session_id);
        let owner_record_key = owner_record_key.to_owned();
        self.typed
            .typed_whitelist
            .transaction(move |tx| {
                if expected.status != "pending"
                    || expected.source != "auto"
                    || expected.target_type != "ip"
                    || expected
                        .expire_at
                        .is_none_or(|end| end <= chrono_like_now_seconds())
                {
                    return Ok(None);
                }
                let Some(session) = redis::string_get_tx(tx, &session_key)?
                    .and_then(|raw| serde_json::from_str::<LoginSession>(&raw).ok())
                else {
                    return Ok(None);
                };
                if crate::auth::login_session_has_expired(&session)
                    || redis::hash_value_in_transaction(tx, &pending_key, &expected.id)?.as_deref()
                        != Some(owner_record_key.as_str())
                    || redis::string_get_tx(tx, &owner_record_key)?.as_deref()
                        != Some(expected.id.as_str())
                {
                    return Ok(None);
                }
                let Some(mut current) =
                    redis::hash_value_in_transaction(tx, WHITELIST_RECORDS, &expected.id)?
                        .as_deref()
                        .and_then(deserialize_whitelist_record)
                else {
                    return Ok(None);
                };
                // Location is the only field a background lookup may have changed.
                expected.ip_location.clone_from(&current.ip_location);
                if current != expected {
                    return Ok(None);
                }
                current.status = "active".into();
                TypedWhitelistRepository::upsert_tx(tx, &typed_whitelist_record(&current)?)?;
                Self::whitelist_insert_pipeline(&current)?.query_in_transaction::<()>(tx)?;
                Ok(Some(current))
            })
            .await
    }

    pub async fn replace_whitelist_record(
        &self,
        previous: &WhitelistRecord,
        next: &WhitelistRecord,
    ) -> crate::storage::StorageResult<()> {
        if self.try_replace_whitelist_record(previous, next).await? {
            return Ok(());
        }
        Err(crate::storage::storage_error(format!(
            "whitelist record {} changed concurrently",
            previous.id
        )))
    }

    pub(crate) async fn try_replace_whitelist_record(
        &self,
        previous: &WhitelistRecord,
        next: &WhitelistRecord,
    ) -> crate::storage::StorageResult<bool> {
        self.replace_whitelist_record_if_current(previous, next, None)
            .await
    }

    pub(crate) async fn replace_whitelist_record_if_current(
        &self,
        previous: &WhitelistRecord,
        next: &WhitelistRecord,
        session_id: Option<&str>,
    ) -> crate::storage::StorageResult<bool> {
        if previous.status == "pending" && next.is_active() {
            return Ok(false);
        }
        if previous.id != next.id {
            return Err(crate::storage::storage_error(
                "whitelist record id cannot change during replacement",
            ));
        }
        let mut pipe = redis::pipe();
        pipe.hset(WHITELIST_RECORDS, &next.id, serde_json::to_string(next)?)
            .ignore();
        if let Some(expire_at) = next.expire_at {
            pipe.zadd(WHITELIST_EXPIRY, &next.id, expire_at).ignore();
        } else {
            pipe.zrem(WHITELIST_EXPIRY, &next.id).ignore();
        }
        queue_remove_whitelist_indexes(&mut pipe, previous);
        queue_whitelist_indexes(&mut pipe, next);
        self.execute_whitelist_record_pipeline_if_current(
            previous,
            TypedWhitelistMutation::Upsert(typed_whitelist_record(next)?),
            pipe,
            session_id,
        )
        .await
    }

    pub async fn delete_whitelist_record(
        &self,
        id: &str,
    ) -> crate::storage::StorageResult<Option<WhitelistRecord>> {
        for _ in 0..WHITELIST_MUTATION_MAX_RETRIES {
            let Some(record) = self.get_whitelist_record(id).await? else {
                return Ok(None);
            };
            let mut pipe = redis::pipe();
            pipe.hdel(WHITELIST_RECORDS, id).ignore();
            pipe.hdel(WHITELIST_DELETED, id).ignore();
            pipe.zrem(WHITELIST_RECORD_ORDER, id).ignore();
            pipe.zrem(WHITELIST_EXPIRY, id).ignore();
            queue_remove_whitelist_indexes(&mut pipe, &record);
            if self
                .execute_whitelist_record_pipeline_if_current(
                    &record,
                    TypedWhitelistMutation::Delete {
                        kind: "record",
                        id: id.to_string(),
                    },
                    pipe,
                    None,
                )
                .await?
            {
                return Ok(Some(record));
            }
        }
        Err(crate::storage::storage_error(format!(
            "whitelist record {id} kept changing during deletion"
        )))
    }

    pub async fn expire_whitelist_record(
        &self,
        id: &str,
    ) -> crate::storage::StorageResult<Option<WhitelistRecord>> {
        for _ in 0..WHITELIST_MUTATION_MAX_RETRIES {
            let Some(record) = self.get_whitelist_record(id).await? else {
                return Ok(None);
            };
            if !record.is_active() {
                return Ok(None);
            }
            let mut next = record.clone();
            next.status = "expired".to_string();
            let mut pipe = redis::pipe();
            pipe.hset(WHITELIST_RECORDS, id, serde_json::to_string(&next)?)
                .ignore();
            pipe.zrem(WHITELIST_RECORD_ORDER, id).ignore();
            pipe.zrem(WHITELIST_EXPIRY, id).ignore();
            queue_remove_whitelist_indexes(&mut pipe, &record);
            if self
                .execute_whitelist_record_pipeline_if_current(
                    &record,
                    TypedWhitelistMutation::Upsert(typed_whitelist_record(&next)?),
                    pipe,
                    None,
                )
                .await?
            {
                return Ok(Some(record));
            }
        }
        Err(crate::storage::storage_error(format!(
            "whitelist record {id} kept changing during expiration"
        )))
    }

    pub(crate) async fn update_whitelist_ip_location(
        &self,
        id: &str,
        ip: &str,
        location: &str,
    ) -> StorageResult<bool> {
        let (id, ip, location) = (id.to_owned(), ip.to_owned(), location.to_owned());
        self.typed
            .typed_whitelist
            .transaction(move |tx| {
                let Some(raw) = redis::hash_value_in_transaction(tx, WHITELIST_RECORDS, &id)?
                else {
                    return Ok(false);
                };
                let Some(mut record) = deserialize_whitelist_record(&raw) else {
                    return Ok(false);
                };
                if record.id != id
                    || record.target_type() != "ip"
                    || crate::http_utils::normalize_ip(&record.ip) != ip
                {
                    return Ok(false);
                }
                if record.ip_location.as_deref() == Some(&location) {
                    return Ok(true);
                }
                // Only patch metadata in the compatibility document. Preserve unknown
                // fields and the exact authorization data used by the SQL triggers.
                let legacy = super::super::discovery::patch_ip_location_tx(tx, &raw, &location)?;
                record.ip_location = Some(location);
                TypedWhitelistRepository::upsert_tx(tx, &typed_whitelist_record(&record)?)?;
                let mut pipe = redis::pipe();
                pipe.hset(WHITELIST_RECORDS, &id, legacy).ignore();
                pipe.query_in_transaction::<()>(tx)?;
                Ok(true)
            })
            .await
    }

    pub async fn update_whitelist_comment(
        &self,
        id: &str,
        comment: String,
    ) -> crate::storage::StorageResult<Option<WhitelistRecord>> {
        for _ in 0..WHITELIST_MUTATION_MAX_RETRIES {
            let Some(previous) = self.get_whitelist_record(id).await? else {
                return Ok(None);
            };
            let mut next = previous.clone();
            next.comment = Some(comment.clone());
            let mut pipe = redis::pipe();
            pipe.hset(WHITELIST_RECORDS, id, serde_json::to_string(&next)?)
                .ignore();
            if self
                .execute_whitelist_record_pipeline_if_current(
                    &previous,
                    TypedWhitelistMutation::Upsert(typed_whitelist_record(&next)?),
                    pipe,
                    None,
                )
                .await?
            {
                return Ok(Some(next));
            }
        }
        Err(crate::storage::storage_error(format!(
            "whitelist record {id} kept changing while updating its comment"
        )))
    }

    pub async fn find_whitelist_records_by_target(
        &self,
        target: &str,
        target_type: &str,
        source: Option<&str>,
    ) -> crate::storage::StorageResult<Vec<WhitelistRecord>> {
        let records = self.list_whitelist_records().await?;
        let mut matched = records
            .into_iter()
            .filter(|record| {
                if let Some(source) = source
                    && record.source != source
                {
                    return false;
                }
                match target_type {
                    "cidr" => record.target_type() == "cidr" && record.ip == target,
                    "cname" => record.target_type() == "cname" && record.ip == target,
                    _ => record.target_type() == "ip" && record.ip == target,
                }
            })
            .collect::<Vec<_>>();
        matched.sort_by_key(|record| std::cmp::Reverse(record.created_at));
        Ok(matched)
    }

    pub async fn get_whitelist_region_group(
        &self,
        id: &str,
    ) -> StorageResult<Option<WhitelistRegionGroupRecord>> {
        let id = id.to_owned();
        self.whitelist_snapshot("region", move |tx| {
            let typed = TypedWhitelistRepository::load_one_tx(tx, "region", &id)
                .and_then(|doc| doc.map(whitelist_region_from_typed).transpose());
            let legacy = redis::hash_value_in_transaction(tx, WHITELIST_REGION_GROUP_RECORDS, &id)?
                .as_deref()
                .and_then(deserialize_whitelist_region_group)
                .filter(|row| row.id == id);
            Ok((typed, legacy))
        })
        .await
    }
}
