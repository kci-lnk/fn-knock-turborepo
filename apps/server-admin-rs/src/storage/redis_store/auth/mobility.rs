use super::*;
use crate::{auth::session_expiration::SessionRenewal, time_utils};

impl Store {
    pub async fn add_session(
        &self,
        session_id: &str,
        session: &LoginSession,
        ttl_seconds: i64,
    ) -> crate::storage::StorageResult<()> {
        let mut conn = self.conn();
        let key = crate::auth_session_keys::session_key(session_id);
        conn.set_ex(
            key,
            serde_json::to_string(session)?,
            ttl_seconds.max(1) as u64,
        )
        .await
    }

    pub async fn get_session(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<Option<LoginSession>> {
        let raw = self.load_auth_session_authority(session_id).await?;
        Ok(raw.and_then(|value| serde_json::from_str(&value).ok()))
    }

    #[cfg(test)]
    pub async fn delete_session(&self, session_id: &str) -> crate::storage::StorageResult<()> {
        let mut conn = self.conn();
        let key = crate::auth_session_keys::session_key(session_id);
        conn.del(key).await
    }

    pub async fn list_login_sessions(
        &self,
    ) -> crate::storage::StorageResult<Vec<(String, LoginSession)>> {
        let values = self.list_session_values().await?;
        Ok(values
            .into_iter()
            .filter_map(|(id, value)| {
                serde_json::from_value::<LoginSession>(value)
                    .ok()
                    .map(|data| (id, data))
            })
            .collect())
    }

    pub async fn list_session_values(&self) -> crate::storage::StorageResult<Vec<(String, Value)>> {
        self.manager.call_auth_read(move |conn|{
            let mut query=conn.prepare_cached("SELECT s.session_id,s.value FROM auth_sessions s JOIN kv_keys k USING(key)
                WHERE k.kind='string' AND (k.expires_at_ms IS NULL OR k.expires_at_ms>?1) ORDER BY s.session_id")?;
            let rows=query.query_map([time_utils::now_ms()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?;
            let mut sessions=Vec::new();
            for row in rows {
                let (id,raw)=row?;
                if let Ok(value)=serde_json::from_str::<Value>(&raw) {sessions.push((id,value));}
            }
            sessions.sort_by(|(_,a),(_,b)|b["loginTime"].as_str().cmp(&a["loginTime"].as_str()));
            Ok(sessions)
        }).await
    }

    pub async fn get_session_value(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<Option<Value>> {
        let raw = self.load_auth_session_authority(session_id).await?;
        Ok(raw.and_then(|value| serde_json::from_str(&value).ok()))
    }

    pub async fn update_session_value(
        &self,
        session_id: &str,
        updates: Map<String, Value>,
    ) -> crate::storage::StorageResult<Option<Value>> {
        let mut conn = self.conn();
        let key = crate::auth_session_keys::session_key(session_id);
        loop {
            let Some(expected_raw) = conn.get::<_, Option<String>>(&key).await? else {
                return Ok(None);
            };
            let mut current = serde_json::from_str::<Value>(&expected_raw)?;
            let Some(object) = current.as_object_mut() else {
                return Ok(None);
            };
            for (field, value) in &updates {
                object.insert(field.clone(), value.clone());
            }
            let next_raw = serde_json::to_string(&current)?;
            let result = compare_and_set_json(&mut conn, &key, &expected_raw, &next_raw).await?;
            match result {
                1 => return Ok(Some(current)),
                0 => continue,
                -1 => return Ok(None),
                _ => {
                    return Err(crate::storage::storage_error(
                        "unexpected session update CAS result",
                    ));
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn renew_login_session(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<SessionRenewal> {
        self.renew_login_session_until(
            session_id,
            tokio::time::Instant::now() + std::time::Duration::from_secs(5),
        )
        .await
    }

    pub(crate) async fn renew_login_session_until(
        &self,
        session_id: &str,
        deadline: tokio::time::Instant,
    ) -> crate::storage::StorageResult<SessionRenewal> {
        let mut conn = self.conn();
        let keys = [
            crate::auth_session_keys::session_key(session_id),
            auth_mobility_binding_key(
                "proxy-session",
                &auth_mobility_subject_hash("proxy-session", session_id),
            ),
            auth_mobility_session_index_key(session_id),
            auth_mobility_timeline_key(session_id),
            auth_mobility_summary_key(session_id),
            auth_mobility_session_pending_whitelist_key(session_id),
            auth_mobility_active_ip_zset_key(session_id),
            auth_mobility_active_ip_details_key(session_id),
        ];
        loop {
            let Some(expected_raw) = self.load_auth_session_authority(session_id).await? else {
                return Ok(SessionRenewal::Expired);
            };
            let session: LoginSession = serde_json::from_str(&expected_raw)?;
            let Some(expiration) = session.sliding_expiration.as_ref() else {
                return Ok(SessionRenewal::Unchanged);
            };
            let now_ms = time_utils::now_ms();
            if time_utils::parse_iso_ms(&expiration.absolute_expires_at)
                .is_none_or(|deadline| deadline <= now_ms)
            {
                return Ok(SessionRenewal::Expired);
            }
            let Some(current_ms) = session
                .expires_at
                .as_deref()
                .and_then(time_utils::parse_iso_ms)
                .filter(|deadline| *deadline > now_ms)
            else {
                return Ok(SessionRenewal::Expired);
            };
            let next_expiry_ms = expiration.next_expiry_ms(current_ms, now_ms);
            let refresh_cookie = expiration.cookie_refresh_due(
                &session.login_time,
                session.browser_cookie_refreshed_at_ms,
                now_ms,
            );
            if next_expiry_ms.is_none() && !refresh_cookie {
                return Ok(SessionRenewal::Unchanged);
            }
            // Keep auxiliary fields and concurrent comment/IP updates intact.
            let mut next: Value = serde_json::from_str(&expected_raw)?;
            if let Some(next_ms) = next_expiry_ms {
                let next_expiry = time_utils::iso_from_ms(next_ms);
                next["expiresAt"] = Value::String(next_expiry.clone());
                if expiration.stream_follows_session && session.stream_access_expires_at.is_some() {
                    next["streamAccessExpiresAt"] = Value::String(next_expiry);
                }
            }
            if refresh_cookie {
                next["browserCookieRefreshedAtMs"] = json!(now_ms);
            }

            let result: i64 = redis::cmd("EVAL")
                .arg("-- fn-knock:eval:renew-session-json-cas:v1")
                .arg(keys.len())
                .arg(keys.as_slice())
                .arg(expected_raw)
                .arg(serde_json::to_string(&next)?)
                .arg(current_ms)
                .arg(next_expiry_ms.unwrap_or(current_ms))
                .arg(session_id)
                .arg(
                    time_utils::now_ms().saturating_add(
                        deadline
                            .saturating_duration_since(tokio::time::Instant::now())
                            .as_millis() as i64,
                    ),
                )
                .query_async(&mut conn)
                .await?;
            match result {
                1 => {
                    return Ok(SessionRenewal::Updated {
                        deadline_extended: next_expiry_ms.is_some(),
                        refresh_cookie,
                    });
                }
                -1 => return Ok(SessionRenewal::Expired),
                0 => continue,
                _ => {
                    return Err(crate::storage::storage_error(
                        "unexpected session renewal result",
                    ));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn initialize_auth_mobility_login_session(
        &self,
        session_id: &str,
        subject_hash: &str,
        binding: &Value,
        login_event: &Value,
        summary: &Value,
        whitelist_record_id: &str,
        ttl_seconds: i64,
    ) -> crate::storage::StorageResult<bool> {
        let ttl_seconds = ttl_seconds.max(1);
        let session_key = crate::auth_session_keys::session_key(session_id);
        let binding_key = auth_mobility_binding_key("proxy-session", subject_hash);
        let session_index_key = auth_mobility_session_index_key(session_id);
        let timeline_key = auth_mobility_timeline_key(session_id);
        let summary_key = auth_mobility_summary_key(session_id);
        let whitelist_owner_key = auth_mobility_whitelist_owner_key(whitelist_record_id);
        let serialized_binding = serde_json::to_string(binding)?;
        let serialized_timeline = serde_json::to_string(&vec![login_event.clone()])?;
        let serialized_summary = serde_json::to_string(summary)?;
        let mut conn = self.conn();
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:initialize-login-mobility-if-session-live:v1
if redis.call("EXISTS", KEYS[1]) == 0 then return 0 end
redis.call("SET", KEYS[2], ARGV[1], "EX", tonumber(ARGV[4]))
redis.call("SET", KEYS[3], ARGV[2], "EX", tonumber(ARGV[4]))
redis.call("SET", KEYS[4], ARGV[3], "EX", tonumber(ARGV[4]))
redis.call("SADD", KEYS[5], KEYS[2])
redis.call("EXPIRE", KEYS[5], tonumber(ARGV[4]))
redis.call("SET", KEYS[6], ARGV[5], "EX", tonumber(ARGV[4]))
return 1
"#,
            )
            .arg(6)
            .arg(session_key)
            .arg(binding_key)
            .arg(timeline_key)
            .arg(summary_key)
            .arg(session_index_key)
            .arg(whitelist_owner_key)
            .arg(serialized_binding)
            .arg(serialized_timeline)
            .arg(serialized_summary)
            .arg(ttl_seconds)
            .arg(session_id)
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    pub async fn add_auth_mobility_pending_whitelist(
        &self,
        session_id: &str,
        whitelist_record_id: &str,
        owner_record_key: &str,
        ttl_seconds: i64,
    ) -> crate::storage::StorageResult<bool> {
        let session_key = crate::auth_session_keys::session_key(session_id);
        let pending_key = auth_mobility_session_pending_whitelist_key(session_id);
        let mut conn = self.conn();
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:add-pending-whitelist-if-session-live:v1
if redis.call("EXISTS", KEYS[1]) == 0 then return 0 end
redis.call("HSET", KEYS[2], ARGV[1], ARGV[2])
redis.call("EXPIRE", KEYS[2], tonumber(ARGV[3]))
return 1
"#,
            )
            .arg(2)
            .arg(session_key)
            .arg(pending_key)
            .arg(whitelist_record_id)
            .arg(owner_record_key)
            .arg(ttl_seconds.max(1))
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    pub async fn remove_auth_mobility_pending_whitelist(
        &self,
        session_id: &str,
        whitelist_record_id: &str,
    ) -> crate::storage::StorageResult<()> {
        let mut conn = self.conn();
        conn.hdel(
            auth_mobility_session_pending_whitelist_key(session_id),
            whitelist_record_id,
        )
        .await
    }

    pub async fn get_auth_mobility_binding(
        &self,
        subject_type: &str,
        subject_key: &str,
    ) -> crate::storage::StorageResult<Option<Value>> {
        let subject_hash = auth_mobility_subject_hash(subject_type, subject_key);
        self.get_json_value(&auth_mobility_binding_key(subject_type, &subject_hash))
            .await
    }

    #[cfg(test)]
    pub async fn save_auth_mobility_binding_with_ttl(
        &self,
        subject_type: &str,
        subject_key: &str,
        binding: &Value,
        ttl_seconds: i64,
    ) -> crate::storage::StorageResult<()> {
        let subject_hash = auth_mobility_subject_hash(subject_type, subject_key);
        let binding_key = auth_mobility_binding_key(subject_type, &subject_hash);
        let serialized_binding = serde_json::to_string(binding)?;
        let mut conn = self.conn();
        conn.set_ex(binding_key, serialized_binding, ttl_seconds.max(1) as u64)
            .await
    }

    pub async fn save_auth_mobility_owned_binding(
        &self,
        subject_type: &str,
        subject_key: &str,
        binding: &Value,
        owner_session_id: &str,
        binding_ttl_seconds: i64,
        session_index_ttl_seconds: Option<i64>,
    ) -> crate::storage::StorageResult<bool> {
        let subject_hash = auth_mobility_subject_hash(subject_type, subject_key);
        let binding_key = auth_mobility_binding_key(subject_type, &subject_hash);
        let session_key = crate::auth_session_keys::session_key(owner_session_id);
        let session_index_key = auth_mobility_session_index_key(owner_session_id);
        let serialized_binding = serde_json::to_string(binding)?;
        let mut conn = self.conn();
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:save-owned-binding-if-session-live:v1
if redis.call("EXISTS", KEYS[1]) == 0 then return 0 end
redis.call("SET", KEYS[2], ARGV[1], "EX", tonumber(ARGV[2]))
redis.call("SADD", KEYS[3], KEYS[2])
if tonumber(ARGV[3]) > 0 then redis.call("EXPIRE", KEYS[3], tonumber(ARGV[3])) end
return 1
"#,
            )
            .arg(3)
            .arg(session_key)
            .arg(binding_key)
            .arg(session_index_key)
            .arg(serialized_binding)
            .arg(binding_ttl_seconds.max(1))
            .arg(session_index_ttl_seconds.unwrap_or_default())
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    pub async fn save_auth_mobility_orphaned_binding(
        &self,
        subject_type: &str,
        subject_key: &str,
        binding: &Value,
        previous_owner_session_id: &str,
    ) -> crate::storage::StorageResult<bool> {
        let subject_hash = auth_mobility_subject_hash(subject_type, subject_key);
        let binding_key = auth_mobility_binding_key(subject_type, &subject_hash);
        let serialized_binding = serde_json::to_string(binding)?;
        let mut conn = self.conn();
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:update-binding-keep-ttl-if-exists:v1
local raw = redis.call("GET", KEYS[1])
if not raw then return 0 end
local ok, current = pcall(cjson.decode, raw)
if not ok or type(current) ~= "table" or current["ownerSessionId"] ~= ARGV[2] then return 0 end
local ttl = redis.call("PTTL", KEYS[1])
if ttl == -2 or ttl == 0 then return 0 end
if ttl > 0 then
  redis.call("SET", KEYS[1], ARGV[1], "PX", ttl)
else
  redis.call("SET", KEYS[1], ARGV[1])
end
redis.call("SREM", KEYS[2], KEYS[1])
return 1
"#,
            )
            .arg(2)
            .arg(&binding_key)
            .arg(auth_mobility_session_index_key(previous_owner_session_id))
            .arg(serialized_binding)
            .arg(previous_owner_session_id)
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    pub async fn save_auth_mobility_binding_keep_ttl(
        &self,
        subject_type: &str,
        subject_key: &str,
        binding: &Value,
        owner_session_id: &str,
    ) -> crate::storage::StorageResult<bool> {
        let subject_hash = auth_mobility_subject_hash(subject_type, subject_key);
        let binding_key = auth_mobility_binding_key(subject_type, &subject_hash);
        let session_key = crate::auth_session_keys::session_key(owner_session_id);
        let serialized_binding = serde_json::to_string(binding)?;
        let mut conn = self.conn();
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:save-binding-keep-ttl-if-session-live:v1
if redis.call("EXISTS", KEYS[1]) == 0 or redis.call("EXISTS", KEYS[2]) == 0 then return 0 end
local ttl = redis.call("PTTL", KEYS[2])
if ttl == -2 or ttl == 0 then return 0 end
if ttl > 0 then
  redis.call("SET", KEYS[2], ARGV[1], "PX", ttl)
else
  redis.call("SET", KEYS[2], ARGV[1])
end
return 1
"#,
            )
            .arg(2)
            .arg(session_key)
            .arg(binding_key)
            .arg(serialized_binding)
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    pub async fn list_auth_mobility_session_binding_keys(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<Vec<String>> {
        let mut conn = self.conn();
        conn.smembers(auth_mobility_session_index_key(session_id))
            .await
    }

    pub async fn remove_auth_mobility_session_bindings(
        &self,
        session_id: &str,
        binding_keys: &[String],
    ) -> crate::storage::StorageResult<()> {
        if binding_keys.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn();
        conn.srem(auth_mobility_session_index_key(session_id), binding_keys)
            .await
    }

    pub async fn append_auth_mobility_timeline_event(
        &self,
        session_id: &str,
        event: &Value,
        seed_login_event: Option<&Value>,
        fallback_ttl_seconds: Option<i64>,
    ) -> crate::storage::StorageResult<bool> {
        let timeline_key = auth_mobility_timeline_key(session_id);
        let summary_key = auth_mobility_summary_key(session_id);
        let (current_events, timeline_ttl) = self.get_json_value_with_ttl(&timeline_key).await?;
        let (stored_summary, summary_ttl) = self.get_json_value_with_ttl(&summary_key).await?;
        let events = current_events
            .and_then(|value| value.as_array().cloned())
            .unwrap_or_default();
        let mut next_events = if events.is_empty() {
            seed_login_event
                .cloned()
                .into_iter()
                .chain(std::iter::once(event.clone()))
                .collect::<Vec<_>>()
        } else {
            events
                .iter()
                .cloned()
                .chain(std::iter::once(event.clone()))
                .collect::<Vec<_>>()
        };
        limit_mobility_timeline_events(&mut next_events, 100);
        let next_summary =
            next_mobility_summary_from_event(&events, stored_summary, event, seed_login_event);
        let ttl = [
            timeline_ttl,
            summary_ttl,
            fallback_ttl_seconds.unwrap_or_default(),
        ]
        .into_iter()
        .filter(|value| *value > 0)
        .max()
        .unwrap_or_default();
        let mut conn = self.conn();
        let serialized_events = serde_json::to_string(&next_events)?;
        let serialized_summary = serde_json::to_string(&next_summary)?;
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:save-timeline-if-session-live:v1
if redis.call("EXISTS", KEYS[1]) == 0 then return 0 end
if tonumber(ARGV[3]) > 0 then
  redis.call("SET", KEYS[2], ARGV[1], "EX", tonumber(ARGV[3]))
  redis.call("SET", KEYS[3], ARGV[2], "EX", tonumber(ARGV[3]))
else
  redis.call("SET", KEYS[2], ARGV[1])
  redis.call("SET", KEYS[3], ARGV[2])
end
return 1
"#,
            )
            .arg(3)
            .arg(crate::auth_session_keys::session_key(session_id))
            .arg(timeline_key)
            .arg(summary_key)
            .arg(serialized_events)
            .arg(serialized_summary)
            .arg(ttl)
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    #[cfg(test)]
    pub async fn get_auth_mobility_active_ip_detail(
        &self,
        session_id: &str,
        ip: &str,
    ) -> crate::storage::StorageResult<Option<Value>> {
        self.hget_json_value(&auth_mobility_active_ip_details_key(session_id), ip)
            .await
    }

    pub async fn list_auth_mobility_active_ip_details(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<Vec<Value>> {
        let mut conn = self.conn();
        let raws: Vec<String> = conn
            .hvals(auth_mobility_active_ip_details_key(session_id))
            .await?;
        Ok(raws
            .into_iter()
            .filter_map(|raw| serde_json::from_str::<Value>(&raw).ok())
            .collect())
    }

    pub async fn clear_auth_mobility_active_ip_session(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<()> {
        let keys = vec![
            auth_mobility_active_ip_zset_key(session_id),
            auth_mobility_active_ip_details_key(session_id),
        ];
        self.delete_keys(&keys).await
    }

    pub async fn save_auth_mobility_active_ip_detail(
        &self,
        session_id: &str,
        ip: &str,
        score: i64,
        detail: &Value,
        ttl_seconds: i64,
    ) -> crate::storage::StorageResult<bool> {
        let ttl_seconds = ttl_seconds.max(1);
        let session_key = crate::auth_session_keys::session_key(session_id);
        let zset_key = auth_mobility_active_ip_zset_key(session_id);
        let detail_key = auth_mobility_active_ip_details_key(session_id);
        let serialized_detail = serde_json::to_string(detail)?;
        let mut conn = self.conn();
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:save-active-ip-if-session-live:v1
if redis.call("EXISTS", KEYS[1]) == 0 then return 0 end
redis.call("ZADD", KEYS[2], tonumber(ARGV[2]), ARGV[1])
redis.call("HSET", KEYS[3], ARGV[1], ARGV[3])
redis.call("EXPIRE", KEYS[2], tonumber(ARGV[4]))
redis.call("EXPIRE", KEYS[3], tonumber(ARGV[4]))
return 1
"#,
            )
            .arg(3)
            .arg(session_key)
            .arg(zset_key)
            .arg(detail_key)
            .arg(ip)
            .arg(score)
            .arg(serialized_detail)
            .arg(ttl_seconds)
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    pub async fn list_auth_mobility_recent_active_ip_details(
        &self,
        session_id: &str,
        since: i64,
    ) -> crate::storage::StorageResult<Vec<Value>> {
        let mut conn = self.conn();
        let ips: Vec<String> = redis::cmd("ZRANGEBYSCORE")
            .arg(auth_mobility_active_ip_zset_key(session_id))
            .arg(since)
            .arg("+inf")
            .query_async(&mut conn)
            .await?;
        if ips.is_empty() {
            return Ok(Vec::new());
        }
        let raws: Vec<Option<String>> = redis::cmd("HMGET")
            .arg(auth_mobility_active_ip_details_key(session_id))
            .arg(ips)
            .query_async(&mut conn)
            .await?;
        Ok(raws
            .into_iter()
            .filter_map(|raw| raw.and_then(|value| serde_json::from_str::<Value>(&value).ok()))
            .collect())
    }

    pub async fn collect_auth_mobility_prune_targets(
        &self,
        session_id: &str,
        cutoff: i64,
        keep_ip: Option<&str>,
        max_entries: usize,
    ) -> crate::storage::StorageResult<Vec<String>> {
        let zset_key = auth_mobility_active_ip_zset_key(session_id);
        let mut conn = self.conn();
        let expired_ips: Vec<String> = redis::cmd("ZRANGEBYSCORE")
            .arg(&zset_key)
            .arg(0)
            .arg(cutoff)
            .query_async(&mut conn)
            .await?;
        let all_ips: Vec<String> = conn.zrange(&zset_key, 0, -1).await?;
        let mut remove_ips = expired_ips.into_iter().collect::<BTreeSet<_>>();
        let remaining_ips = all_ips
            .into_iter()
            .filter(|ip| !remove_ips.contains(ip))
            .collect::<Vec<_>>();
        let overflow_count = remaining_ips.len().saturating_sub(max_entries);
        if overflow_count > 0 {
            let keep_ip = keep_ip.unwrap_or("");
            for ip in remaining_ips
                .into_iter()
                .filter(|ip| ip != keep_ip)
                .take(overflow_count)
            {
                remove_ips.insert(ip);
            }
        }
        Ok(remove_ips.into_iter().collect())
    }

    pub async fn remove_auth_mobility_active_ips(
        &self,
        session_id: &str,
        ips: &[String],
    ) -> crate::storage::StorageResult<Vec<Value>> {
        if ips.is_empty() {
            return Ok(Vec::new());
        }
        let detail_key = auth_mobility_active_ip_details_key(session_id);
        let mut conn = self.conn();
        let raws: Vec<Option<String>> = redis::cmd("HMGET")
            .arg(&detail_key)
            .arg(ips)
            .query_async(&mut conn)
            .await?;
        let details = raws
            .into_iter()
            .filter_map(|raw| raw.and_then(|value| serde_json::from_str::<Value>(&value).ok()))
            .collect::<Vec<_>>();
        let mut pipe = redis::pipe();
        pipe.zrem(auth_mobility_active_ip_zset_key(session_id), ips)
            .ignore();
        pipe.hdel(detail_key, ips).ignore();
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(details)
    }

    pub async fn expire_auth_mobility_active_ip_keys(
        &self,
        session_id: &str,
        ttl_seconds: i64,
    ) -> crate::storage::StorageResult<()> {
        let ttl_seconds = ttl_seconds.max(1);
        let mut conn = self.conn();
        let mut pipe = redis::pipe();
        pipe.expire(auth_mobility_active_ip_zset_key(session_id), ttl_seconds)
            .ignore();
        pipe.expire(auth_mobility_active_ip_details_key(session_id), ttl_seconds)
            .ignore();
        let _: () = pipe.query_async(&mut conn).await?;
        Ok(())
    }

    pub async fn set_auth_mobility_whitelist_owner(
        &self,
        whitelist_record_id: &str,
        session_id: &str,
        ttl_seconds: i64,
    ) -> crate::storage::StorageResult<bool> {
        let session_key = crate::auth_session_keys::session_key(session_id);
        let owner_key = auth_mobility_whitelist_owner_key(whitelist_record_id);
        let mut conn = self.conn();
        let result: i64 = redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:set-whitelist-owner-if-session-live:v1
if redis.call("EXISTS", KEYS[1]) == 0 then return 0 end
redis.call("SET", KEYS[2], ARGV[1], "EX", tonumber(ARGV[2]))
return 1
"#,
            )
            .arg(2)
            .arg(session_key)
            .arg(owner_key)
            .arg(session_id)
            .arg(ttl_seconds.max(1))
            .query_async(&mut conn)
            .await?;
        Ok(result == 1)
    }

    pub async fn destroy_auth_mobility_session(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<Vec<String>> {
        let session_index_key = auth_mobility_session_index_key(session_id);
        let active_details_key = auth_mobility_active_ip_details_key(session_id);
        let active_zset_key = auth_mobility_active_ip_zset_key(session_id);
        let timeline_key = auth_mobility_timeline_key(session_id);
        let summary_key = auth_mobility_summary_key(session_id);
        let pending_key = auth_mobility_session_pending_whitelist_key(session_id);
        let proxy_hash = auth_mobility_subject_hash("proxy-session", session_id);
        let proxy_binding_key = auth_mobility_binding_key("proxy-session", &proxy_hash);
        let session_key = crate::auth_session_keys::session_key(session_id);
        let mutation_lock_key = crate::auth_mobility_keys::session_mutation_lock_key(session_id);

        let mut conn = self.conn();
        redis::cmd("EVAL")
            .arg(
                r#"
-- fn-knock:eval:destroy-mobility-session-and-authority:v2
local session_id = ARGV[1]
local owner_prefix = ARGV[2]
local whitelist_ids = {}
local seen_whitelist = {}
local owner_record_keys = {}
local seen_binding = {}

local function add_whitelist(id)
  if type(id) == "string" and id ~= "" and not seen_whitelist[id] then
    seen_whitelist[id] = true
    table.insert(whitelist_ids, id)
  end
end

local function inspect_json(raw, collect_owner_record_key)
  if not raw then return nil end
  local ok, decoded = pcall(cjson.decode, raw)
  if not ok or type(decoded) ~= "table" then return nil end
  add_whitelist(decoded["whitelistRecordId"])
  if collect_owner_record_key then
    local owner_record_key = decoded["autoWhitelistOwnerRecordKey"]
    if type(owner_record_key) == "string" and owner_record_key ~= "" then
      owner_record_keys[owner_record_key] = true
    end
  end
  return decoded
end

local binding_keys = redis.call("SMEMBERS", KEYS[1])
table.insert(binding_keys, KEYS[6])
for _, binding_key in ipairs(binding_keys) do
  if not seen_binding[binding_key] then
    seen_binding[binding_key] = true
    local raw = redis.call("GET", binding_key)
    if raw then
      local ok, decoded = pcall(cjson.decode, raw)
      if ok and type(decoded) == "table" then
        local owner = decoded["ownerSessionId"]
        if binding_key == KEYS[6] or owner == session_id then
          add_whitelist(decoded["whitelistRecordId"])
          redis.call("DEL", binding_key)
        end
      elseif binding_key == KEYS[6] then
        redis.call("DEL", binding_key)
      end
    end
  end
end

for _, raw in ipairs(redis.call("HVALS", KEYS[2])) do inspect_json(raw, true) end
local pending = redis.call("HGETALL", KEYS[7])
for index = 1, #pending, 2 do
  add_whitelist(pending[index])
  local owner_record_key = pending[index + 1]
  if owner_record_key and owner_record_key ~= "" then owner_record_keys[owner_record_key] = true end
end

for owner_record_key, _ in pairs(owner_record_keys) do redis.call("DEL", owner_record_key) end
for _, id in ipairs(whitelist_ids) do
  local owner_key = owner_prefix .. id .. ":session"
  if redis.call("GET", owner_key) == session_id then redis.call("DEL", owner_key) end
end
redis.call("DEL", KEYS[1], KEYS[2], KEYS[3], KEYS[4], KEYS[5], KEYS[7], KEYS[8], KEYS[9])
table.sort(whitelist_ids)
return whitelist_ids
"#,
            )
            .arg(9)
            .arg(session_index_key)
            .arg(active_details_key)
            .arg(active_zset_key)
            .arg(timeline_key)
            .arg(summary_key)
            .arg(proxy_binding_key)
            .arg(pending_key)
            .arg(session_key)
            .arg(mutation_lock_key)
            .arg(session_id)
            .arg("fn_knock:auth_mobility:whitelist:")
            .query_async(&mut conn)
            .await
    }

    pub async fn list_auth_mobility_session_whitelist_ids(
        &self,
        session_id: &str,
    ) -> crate::storage::StorageResult<Vec<String>> {
        let session_index_key = auth_mobility_session_index_key(session_id);
        let active_details_key = auth_mobility_active_ip_details_key(session_id);
        let pending_key = auth_mobility_session_pending_whitelist_key(session_id);
        let proxy_hash = auth_mobility_subject_hash("proxy-session", session_id);
        let proxy_binding_key = auth_mobility_binding_key("proxy-session", &proxy_hash);
        let mut conn = self.conn();
        let whitelist_ids = redis::cmd("EVAL")
            .arg(COLLECT_AUTH_MOBILITY_SESSION_WHITELIST_SCRIPT)
            .arg(4)
            .arg(session_index_key)
            .arg(active_details_key)
            .arg(proxy_binding_key)
            .arg(pending_key)
            .arg(session_id)
            .query_async(&mut conn)
            .await?;
        Ok(whitelist_ids)
    }
}

impl Store {
    /// Touch only an existing, still-live IP. Both the sorted index and its
    /// detail must refer to the same observation. Never recreate either row.
    pub(crate) async fn touch_existing_session_ip(
        &self,
        id: &str,
        ip: &str,
        previous: i64,
        observed: i64,
        window: i64,
        deadline: tokio::time::Instant,
    ) -> crate::storage::StorageResult<bool> {
        use tokio_rusqlite::rusqlite::{OptionalExtension, TransactionBehavior, params};
        let key = crate::auth_session_keys::session_key(id);
        let detail = auth_mobility_active_ip_details_key(id);
        let scores = auth_mobility_active_ip_zset_key(id);
        let ip = ip.to_owned();
        self.manager
            .call_named("auth.touch_existing_ip", move |db| {
                let Some(remaining) = deadline.checked_duration_since(tokio::time::Instant::now())
                else {
                    return Ok(false);
                };
                // Never pin the shared writer for the normal 5s busy timeout on an optional touch.
                let previous_busy: i64 =
                    db.pragma_query_value(None, "busy_timeout", |r| r.get(0))?;
                db.busy_timeout(remaining.min(std::time::Duration::from_millis(50)))?;
                let result = (|| {
                    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    let now = time_utils::now_ms();
                    if deadline <= tokio::time::Instant::now()
                        || observed <= previous
                        || previous <= now.div_euclid(1000) - window
                    {
                        return Ok(false);
                    }
                    let live: Option<String> = tx
                        .query_row(
                            "SELECT s.value FROM auth_sessions s JOIN kv_keys k ON k.key=s.key
                 JOIN kv_keys d ON d.key=?2 JOIN kv_keys z ON z.key=?3
                 WHERE s.key=?1 AND s.ip=?4 AND (k.expires_at_ms IS NULL OR k.expires_at_ms>?5)
                   AND (d.expires_at_ms IS NULL OR d.expires_at_ms>?5)
                   AND (z.expires_at_ms IS NULL OR z.expires_at_ms>?5)",
                            params![
                                key,
                                detail,
                                scores,
                                ip.parse::<std::net::IpAddr>()
                                    .map(|addr| addr.to_string())
                                    .unwrap_or_default(),
                                now
                            ],
                            |r| r.get(0),
                        )
                        .optional()?;
                    let Some(session) =
                        live.and_then(|v| serde_json::from_str::<LoginSession>(&v).ok())
                    else {
                        return Ok(false);
                    };
                    if crate::auth::login_session_has_expired(&session) {
                        return Ok(false);
                    }
                    if tx.execute(
                        "UPDATE auth_session_ips SET value=json_set(value,'$.lastSeenAt',?4)
                WHERE key=?1 AND field=?2 AND last_seen=?3 AND json_extract(value,'$.ip')=?2",
                        params![detail, ip, previous, observed],
                    )? != 1
                        || tx.execute(
                            "UPDATE kv_zset SET score=?4 WHERE key=?1 AND member=?2 AND score=?3",
                            params![scores, ip, previous, observed],
                        )? != 1
                        || deadline <= tokio::time::Instant::now()
                    {
                        return Ok(false);
                    }
                    tx.commit()?;
                    Ok(true)
                })();
                db.busy_timeout(std::time::Duration::from_millis(previous_busy as u64))?;
                result
            })
            .await
    }
}
