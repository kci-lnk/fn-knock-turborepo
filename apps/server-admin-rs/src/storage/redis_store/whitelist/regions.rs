use super::*;

impl Store {
    pub async fn migrate_whitelist_region_groups_to_ipsets(
        &self,
    ) -> crate::storage::StorageResult<Vec<WhitelistRegionGroupRecord>> {
        let mut conn = self.conn();
        let all: HashMap<String, String> = conn.hgetall(WHITELIST_REGION_GROUP_RECORDS).await?;
        let now = chrono_like_now_seconds();
        let mut active = Vec::new();
        let mut rewritten = Vec::new();
        for (field, raw) in all {
            let Some(mut record) = deserialize_whitelist_region_group(&raw) else {
                return Err(crate::storage::storage_error(format!(
                    "whitelist region group {field} is malformed"
                )));
            };
            if record.id != field {
                return Err(crate::storage::storage_error(format!(
                    "whitelist region group field {field} does not match record id {}",
                    record.id
                )));
            }
            let is_active =
                record.is_active() && record.expire_at.is_none_or(|expire_at| expire_at > now);
            if is_active {
                let mut policy = if let Some(value) = record.policy.as_ref() {
                    crate::cidr::CompiledIpSet::from_transport_value(value).map_err(|error| {
                        crate::storage::storage_error(format!(
                            "whitelist region group {} policy is invalid: {error}",
                            record.id
                        ))
                    })?
                } else {
                    crate::cidr::compile_ip_set(&record.cidrs).map_err(|error| {
                        crate::storage::storage_error(format!(
                            "whitelist region group {} CIDRs are invalid: {error}",
                            record.id
                        ))
                    })?
                }
                .into_current_format();
                if !record.policy_id.trim().is_empty() && record.policy_id != policy.id {
                    return Err(crate::storage::storage_error(format!(
                        "whitelist region group {} policy reference mismatch",
                        record.id
                    )));
                }
                if record.source_cidr_count > 0 {
                    policy.source_cidr_count = record.source_cidr_count;
                }
                record.source_cidr_count = policy.source_cidr_count;
                record.range_count = policy.range_count();
                record.policy_id = policy.id.clone();
                record.policy = Some(policy.to_transport_value());
                record.cidrs.clear();
                active.push(record.clone());
            } else {
                if record.status == "active" {
                    record.status = "expired".to_string();
                    record.updated_at = now;
                }
                record.cidrs.clear();
                record.policy_id.clear();
                record.policy = None;
                record.source_cidr_count = 0;
                record.range_count = 0;
            }
            rewritten.push(record);
        }

        let mut pipe = redis::pipe();
        pipe.del(WHITELIST_REGION_GROUP_ORDER).ignore();
        pipe.del(WHITELIST_REGION_GROUP_EXPIRY).ignore();
        for record in &rewritten {
            pipe.hset(
                WHITELIST_REGION_GROUP_RECORDS,
                &record.id,
                serde_json::to_string(record)?,
            )
            .ignore();
            if record.is_active() {
                pipe.zadd(WHITELIST_REGION_GROUP_ORDER, &record.id, record.created_at)
                    .ignore();
                if let Some(expire_at) = record.expire_at {
                    pipe.zadd(WHITELIST_REGION_GROUP_EXPIRY, &record.id, expire_at)
                        .ignore();
                }
            }
        }
        drop(conn);
        let typed_regions = rewritten
            .iter()
            .map(typed_whitelist_region)
            .collect::<crate::storage::StorageResult<Vec<_>>>()?;
        self.execute_typed_whitelist_pipeline(
            TypedWhitelistMutation::ReplaceKind {
                kind: "region",
                documents: typed_regions,
            },
            pipe,
        )
        .await?;
        active.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok(active)
    }

    pub async fn list_whitelist_region_groups(
        &self,
    ) -> crate::storage::StorageResult<Vec<WhitelistRegionGroupRecord>> {
        self.whitelist_snapshot("region list", |tx| {
            let typed = TypedWhitelistRepository::load_kind_tx(tx, "region").and_then(|docs| {
                let mut rows = docs
                    .into_iter()
                    .map(whitelist_region_from_typed)
                    .collect::<crate::storage::StorageResult<Vec<_>>>()?;
                rows.retain(WhitelistRegionGroupRecord::is_active);
                Ok(rows)
            });
            let entries = redis::ordered_hash_entries_in_transaction(
                tx,
                WHITELIST_REGION_GROUP_ORDER,
                WHITELIST_REGION_GROUP_RECORDS,
            )?;
            let mut stale_ids = Vec::new();
            let mut records = Vec::new();
            for (id, raw) in entries {
                let Some(raw) = raw else {
                    stale_ids.push(id);
                    continue;
                };
                let Some(record) =
                    deserialize_whitelist_region_group(&raw).filter(|row| row.id == id)
                else {
                    stale_ids.push(id);
                    continue;
                };
                if record.is_active() {
                    records.push(record);
                } else {
                    stale_ids.push(id);
                }
            }

            if !stale_ids.is_empty() {
                let mut pipe = redis::pipe();
                pipe.zrem(WHITELIST_REGION_GROUP_ORDER, stale_ids.clone())
                    .ignore();
                pipe.zrem(WHITELIST_REGION_GROUP_EXPIRY, stale_ids).ignore();
                pipe.query_in_transaction::<()>(tx)?;
            }
            records.sort_by(|left, right| {
                right
                    .created_at
                    .cmp(&left.created_at)
                    .then_with(|| right.id.cmp(&left.id))
            });
            Ok((typed, records))
        })
        .await
    }

    pub async fn insert_whitelist_region_group(
        &self,
        record: &WhitelistRegionGroupRecord,
    ) -> crate::storage::StorageResult<()> {
        let mut pipe = redis::pipe();
        pipe.hset(
            WHITELIST_REGION_GROUP_RECORDS,
            &record.id,
            serde_json::to_string(record)?,
        )
        .ignore();
        pipe.zadd(WHITELIST_REGION_GROUP_ORDER, &record.id, record.created_at)
            .ignore();
        if let Some(expire_at) = record.expire_at {
            pipe.zadd(WHITELIST_REGION_GROUP_EXPIRY, &record.id, expire_at)
                .ignore();
        }
        self.execute_typed_whitelist_pipeline(
            TypedWhitelistMutation::Upsert(typed_whitelist_region(record)?),
            pipe,
        )
        .await
    }

    pub async fn delete_whitelist_region_group(
        &self,
        id: &str,
    ) -> crate::storage::StorageResult<Option<WhitelistRegionGroupRecord>> {
        for _ in 0..WHITELIST_MUTATION_MAX_RETRIES {
            let Some(record) = self.get_whitelist_region_group(id).await? else {
                return Ok(None);
            };
            if !record.is_active() {
                return Ok(None);
            }
            let mut next = record.clone();
            next.status = "deleted".to_string();
            next.updated_at = chrono_like_now_seconds();
            next.cidrs.clear();
            next.policy_id.clear();
            next.policy = None;
            next.source_cidr_count = 0;
            next.range_count = 0;
            let mut pipe = redis::pipe();
            pipe.hset(
                WHITELIST_REGION_GROUP_RECORDS,
                id,
                serde_json::to_string(&next)?,
            )
            .ignore();
            pipe.zrem(WHITELIST_REGION_GROUP_ORDER, id).ignore();
            pipe.zrem(WHITELIST_REGION_GROUP_EXPIRY, id).ignore();
            if self
                .execute_whitelist_region_pipeline_if_current(
                    &record,
                    TypedWhitelistMutation::Upsert(typed_whitelist_region(&next)?),
                    pipe,
                )
                .await?
            {
                return Ok(Some(record));
            }
        }
        Err(crate::storage::storage_error(format!(
            "whitelist region group {id} kept changing during deletion"
        )))
    }

    pub async fn expire_whitelist_region_group(
        &self,
        id: &str,
    ) -> crate::storage::StorageResult<Option<WhitelistRegionGroupRecord>> {
        for _ in 0..WHITELIST_MUTATION_MAX_RETRIES {
            let Some(record) = self.get_whitelist_region_group(id).await? else {
                return Ok(None);
            };
            if !record.is_active() {
                return Ok(None);
            }
            let mut next = record.clone();
            next.status = "expired".to_string();
            next.updated_at = chrono_like_now_seconds();
            next.cidrs.clear();
            next.policy_id.clear();
            next.policy = None;
            next.source_cidr_count = 0;
            next.range_count = 0;
            let mut pipe = redis::pipe();
            pipe.hset(
                WHITELIST_REGION_GROUP_RECORDS,
                id,
                serde_json::to_string(&next)?,
            )
            .ignore();
            pipe.zrem(WHITELIST_REGION_GROUP_ORDER, id).ignore();
            pipe.zrem(WHITELIST_REGION_GROUP_EXPIRY, id).ignore();
            if self
                .execute_whitelist_region_pipeline_if_current(
                    &record,
                    TypedWhitelistMutation::Upsert(typed_whitelist_region(&next)?),
                    pipe,
                )
                .await?
            {
                return Ok(Some(record));
            }
        }
        Err(crate::storage::storage_error(format!(
            "whitelist region group {id} kept changing during expiration"
        )))
    }

    pub async fn cleanup_whitelist_concrete_targets(
        &self,
        targets: &[WhitelistConcreteTarget],
    ) -> crate::storage::StorageResult<Vec<WhitelistConcreteTarget>> {
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let targets = unique_concrete_targets(targets);
        self.typed
            .typed_whitelist
            .transaction(move |tx| {
                // A new or pending grant can share an IP with the removed grant.
                // Decide what to prune under the same write lock as the deletion.
                let referenced = Self::indexed_whitelist_records_tx(tx)?
                    .into_iter()
                    .flat_map(|record| record.concrete_targets())
                    .map(|target| (target.target_type, target.target))
                    .collect::<BTreeSet<_>>();
                let mut policies = Vec::new();
                if targets.iter().any(|target| target.target_type == "cidr") {
                    for (id, raw) in redis::ordered_hash_entries_in_transaction(
                        tx,
                        WHITELIST_REGION_GROUP_ORDER,
                        WHITELIST_REGION_GROUP_RECORDS,
                    )? {
                        if let Some(region) =
                            raw.as_deref().and_then(deserialize_whitelist_region_group)
                            && region.id == id
                            && region.is_active()
                            && let Some(policy) = region.policy()
                        {
                            policies.push(policy);
                        }
                    }
                }
                let active_region_policy = crate::cidr::union_ip_sets(policies.iter());
                let mut removed = Vec::new();
                let mut pipe = redis::pipe();
                for target in targets {
                    if referenced.contains(&(target.target_type.clone(), target.target.clone())) {
                        continue;
                    }
                    if target.target_type == "cidr" {
                        if active_region_policy.contains_cidr(&target.target) {
                            continue;
                        }
                        pipe.srem(WHITELIST_CIDR_RECORDS, &target.record_id)
                            .ignore();
                    } else {
                        pipe.srem(WHITELIST_IPS, &target.target).ignore();
                        pipe.del(whitelist_ip_records_key(&target.target)).ignore();
                    }
                    removed.push(target);
                }
                if !removed.is_empty() {
                    pipe.query_in_transaction::<()>(tx)?;
                }
                Ok(removed)
            })
            .await
    }

    pub async fn list_whitelist_active_concrete_targets(
        &self,
    ) -> crate::storage::StorageResult<Vec<WhitelistConcreteTarget>> {
        let now = chrono_like_now_seconds();
        let mut targets = Vec::new();
        for record in self.list_whitelist_records().await? {
            if !record.is_active() {
                continue;
            }
            if record.expire_at.is_some_and(|expire_at| expire_at <= now) {
                continue;
            }
            targets.extend(record.concrete_targets());
        }
        Ok(targets)
    }

    pub async fn save_gateway_trusted_client_ips_runtime(
        &self,
        runtime: &Value,
    ) -> crate::storage::StorageResult<()> {
        self.set_json_value(GATEWAY_TRUSTED_CLIENT_IPS_RUNTIME, runtime)
            .await
    }

    pub async fn save_reverse_proxy_trusted_ips_runtime(
        &self,
        runtime: &Value,
    ) -> crate::storage::StorageResult<()> {
        self.set_json_value(REVERSE_PROXY_TRUSTED_IPS_RUNTIME, runtime)
            .await
    }

    fn indexed_whitelist_records_tx(
        tx: &tokio_rusqlite::rusqlite::Transaction<'_>,
    ) -> crate::storage::StorageResult<Vec<WhitelistRecord>> {
        let all = redis::hash_entries_in_transaction(tx, WHITELIST_RECORDS)?;
        let mut records = Vec::new();
        for (id, raw) in all {
            if let Some(record) = deserialize_whitelist_record(&raw)
                && record.id == id
                && (record.is_active() || record.status == "pending")
            {
                records.push(record);
            }
        }
        Ok(records)
    }

    pub(super) fn rebuild_whitelist_indexes_tx(
        tx: &tokio_rusqlite::rusqlite::Transaction<'_>,
    ) -> crate::storage::StorageResult<Vec<WhitelistRecord>> {
        let existing_ips = redis::set_members_in_transaction(tx, WHITELIST_IPS)?;
        let mut records = Self::indexed_whitelist_records_tx(tx)?;
        records.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });

        let mut pipe = redis::pipe();
        pipe.del(WHITELIST_RECORD_ORDER).ignore();
        pipe.del(WHITELIST_EXPIRY).ignore();
        pipe.del(WHITELIST_IPS).ignore();
        pipe.del(WHITELIST_CIDR_RECORDS).ignore();
        for ip in existing_ips {
            pipe.del(whitelist_ip_records_key(&ip)).ignore();
        }
        for record in &records {
            pipe.zadd(WHITELIST_RECORD_ORDER, &record.id, record.created_at)
                .ignore();
            if let Some(expire_at) = record.expire_at {
                pipe.zadd(WHITELIST_EXPIRY, &record.id, expire_at).ignore();
            }
            queue_whitelist_indexes(&mut pipe, record);
        }
        pipe.query_in_transaction::<()>(tx)?;
        // Promotion reuses these indexes; pending grants are not active yet.
        records.retain(WhitelistRecord::is_active);
        Ok(records)
    }

    pub(super) async fn execute_whitelist_record_pipeline_if_current(
        &self,
        expected: &WhitelistRecord,
        mutation: TypedWhitelistMutation,
        pipe: redis::Pipeline,
        session_id: Option<&str>,
    ) -> crate::storage::StorageResult<bool> {
        let expected_json = serde_json::to_string(expected)?;
        let expected_id = expected.id.clone();
        let grant_owner = session_id.map(|id| {
            (
                id.to_owned(),
                crate::auth_session_keys::session_key(id),
                auth_mobility_whitelist_owner_key(&expected.id),
            )
        });
        self.conn()
            .call(move |conn| {
                let tx = conn.transaction_with_behavior(
                    tokio_rusqlite::rusqlite::TransactionBehavior::Immediate,
                )?;
                if let Some((id, session_key, owner_key)) = &grant_owner
                    && (redis::string_get_tx(&tx, session_key)?.is_none()
                        || redis::string_get_tx(&tx, owner_key)?.as_deref() != Some(id.as_str()))
                {
                    tx.commit()?;
                    return Ok(false);
                }
                let matched = redis::hash_field_matches_in_transaction(
                    &tx,
                    WHITELIST_RECORDS,
                    &expected_id,
                    |raw| {
                        raw.and_then(deserialize_whitelist_record)
                            .and_then(|record| serde_json::to_string(&record).ok())
                            .is_some_and(|current| current == expected_json)
                    },
                )?;
                if matched {
                    apply_typed_whitelist_mutation(&tx, mutation)?;
                    pipe.query_in_transaction::<()>(&tx)?;
                    if let Some((_, session_key, owner_key)) = &grant_owner {
                        tx.execute(
                            "UPDATE kv_keys SET expires_at_ms =
                             (SELECT expires_at_ms FROM kv_keys WHERE key = ?2) WHERE key = ?1",
                            [owner_key, session_key],
                        )?;
                    }
                }
                tx.commit()?;
                Ok(matched)
            })
            .await
    }

    pub(super) async fn execute_whitelist_region_pipeline_if_current(
        &self,
        expected: &WhitelistRegionGroupRecord,
        mutation: TypedWhitelistMutation,
        pipe: redis::Pipeline,
    ) -> crate::storage::StorageResult<bool> {
        let expected_json = serde_json::to_string(expected)?;
        let expected_id = expected.id.clone();
        self.conn()
            .call(move |conn| {
                let tx = conn.transaction_with_behavior(
                    tokio_rusqlite::rusqlite::TransactionBehavior::Immediate,
                )?;
                let matched = redis::hash_field_matches_in_transaction(
                    &tx,
                    WHITELIST_REGION_GROUP_RECORDS,
                    &expected_id,
                    |raw| {
                        raw.and_then(deserialize_whitelist_region_group)
                            .and_then(|record| serde_json::to_string(&record).ok())
                            .is_some_and(|current| current == expected_json)
                    },
                )?;
                if matched {
                    apply_typed_whitelist_mutation(&tx, mutation)?;
                    pipe.query_in_transaction::<()>(&tx)?;
                }
                tx.commit()?;
                Ok(matched)
            })
            .await
    }

    pub(super) async fn execute_typed_whitelist_pipeline(
        &self,
        mutation: TypedWhitelistMutation,
        pipe: redis::Pipeline,
    ) -> crate::storage::StorageResult<()> {
        self.conn()
            .call(move |conn| {
                let tx = conn.transaction_with_behavior(
                    tokio_rusqlite::rusqlite::TransactionBehavior::Immediate,
                )?;
                apply_typed_whitelist_mutation(&tx, mutation)?;
                pipe.query_in_transaction::<()>(&tx)?;
                tx.commit()?;
                Ok(())
            })
            .await
    }
}
