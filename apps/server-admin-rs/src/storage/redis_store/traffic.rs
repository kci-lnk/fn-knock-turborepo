use super::*;

pub(super) const TRAFFIC_KEY_INDEX: &str = "fn_knock:traffic:keys";
pub(super) const ERROR5XX_KEY_INDEX: &str = "fn_knock:errors:5xx:keys";
pub(super) fn traffic_scope_segment(
    user_id: &str,
    host: Option<&str>,
    stream: Option<&str>,
) -> String {
    let host = host.map(str::trim).filter(|value| !value.is_empty());
    let stream = stream.map(str::trim).filter(|value| !value.is_empty());
    match (host, stream) {
        (Some(host), _) => {
            let encoded = crate::http_utils::url_encode_component(host);
            format!("{user_id}:host:{encoded}")
        }
        (None, Some(stream)) => {
            let encoded = crate::http_utils::url_encode_component(stream);
            format!("{user_id}:stream:{encoded}")
        }
        (None, None) => user_id.to_string(),
    }
}

pub(super) fn traffic_key(
    user_id: &str,
    direction: &str,
    host: Option<&str>,
    stream: Option<&str>,
) -> String {
    format!(
        "fn_knock:traffic:{}:{}",
        traffic_scope_segment(user_id, host, stream),
        direction
    )
}

pub(super) fn traffic_last_total_key(
    user_id: &str,
    direction: &str,
    host: Option<&str>,
    stream: Option<&str>,
) -> String {
    format!(
        "fn_knock:traffic:last:{}:{}",
        traffic_scope_segment(user_id, host, stream),
        direction
    )
}

pub(super) fn error5xx_key(user_id: &str, host: Option<&str>, stream: Option<&str>) -> String {
    format!(
        "fn_knock:errors:{}:5xx",
        traffic_scope_segment(user_id, host, stream)
    )
}

pub(super) fn error5xx_last_total_key(
    user_id: &str,
    host: Option<&str>,
    stream: Option<&str>,
) -> String {
    format!(
        "fn_knock:errors:last:{}:5xx",
        traffic_scope_segment(user_id, host, stream)
    )
}

pub(super) fn chrono_like_now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

pub(super) fn parse_finite(value: &Option<String>) -> Option<f64> {
    let parsed = value.as_ref()?.parse::<f64>().ok()?;
    parsed.is_finite().then_some(parsed)
}

pub(super) fn compute_counter_delta(current_total: f64, last_total: Option<f64>) -> f64 {
    if !current_total.is_finite() || current_total < 0.0 {
        return 0.0;
    }
    let Some(last_total) = last_total else {
        return current_total;
    };
    if !last_total.is_finite() || last_total < 0.0 {
        return current_total;
    }
    if current_total >= last_total {
        current_total - last_total
    } else {
        current_total
    }
}

pub(super) fn finite_number_string(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

pub(super) fn traffic_member(ts: i64, delta: f64) -> String {
    format!("{ts}:{}", finite_number_string(delta))
}

pub(super) fn parse_traffic_points(members: &[String]) -> Vec<TrafficDeltaPoint> {
    let mut points = Vec::new();
    for member in members {
        let Some((ts, delta)) = member.split_once(':') else {
            continue;
        };
        let Ok(ts) = ts.parse::<i64>() else {
            continue;
        };
        let Ok(delta) = delta.parse::<f64>() else {
            continue;
        };
        if !delta.is_finite() {
            continue;
        }
        points.push(TrafficDeltaPoint { ts, delta });
    }
    points
}

impl Store {
    pub async fn list_traffic_window(
        &self,
        user_id: &str,
        direction: &str,
        from_sec: i64,
        to_sec: i64,
        host: Option<&str>,
        stream: Option<&str>,
    ) -> crate::storage::StorageResult<(Option<i64>, Vec<TrafficDeltaPoint>)> {
        let key = traffic_key(user_id, direction, host, stream);
        let mut conn = self.conn();
        let (previous_ts, members) = conn
            .zrangebyscore_analytics(key, from_sec, to_sec, true)
            .await?;
        Ok((previous_ts, parse_traffic_points(&members)))
    }

    pub async fn list_error5xx_points(
        &self,
        user_id: &str,
        from_sec: i64,
        to_sec: i64,
        host: Option<&str>,
        stream: Option<&str>,
    ) -> crate::storage::StorageResult<Vec<TrafficDeltaPoint>> {
        let key = error5xx_key(user_id, host, stream);
        let mut conn = self.conn();
        let (_, members) = conn
            .zrangebyscore_analytics(key, from_sec, to_sec, false)
            .await?;
        Ok(parse_traffic_points(&members))
    }

    pub async fn record_traffic_snapshot(
        &self,
        user_id: &str,
        records: &[TrafficSnapshotRecord],
        now_sec: i64,
        keep_seconds: i64,
    ) -> crate::storage::StorageResult<(f64, f64, f64)> {
        if records.is_empty() {
            return Ok((0.0, 0.0, 0.0));
        }

        let keep_seconds = keep_seconds.clamp(60, 365 * 24 * 3600);
        let expire_before_sec = now_sec - keep_seconds;
        let mut last_keys = Vec::with_capacity(records.len() * 3);
        for record in records {
            last_keys.push(traffic_last_total_key(
                user_id,
                "in",
                record.host.as_deref(),
                record.stream.as_deref(),
            ));
            last_keys.push(traffic_last_total_key(
                user_id,
                "out",
                record.host.as_deref(),
                record.stream.as_deref(),
            ));
            last_keys.push(error5xx_last_total_key(
                user_id,
                record.host.as_deref(),
                record.stream.as_deref(),
            ));
        }

        let mut conn = self.conn();
        let last_values: Vec<Option<String>> = redis::cmd("MGET")
            .arg(last_keys)
            .query_async(&mut conn)
            .await?;

        let mut pipe = redis::pipe();
        let mut global_delta_in = 0.0;
        let mut global_delta_out = 0.0;
        let mut global_delta_5xx = 0.0;

        for (index, record) in records.iter().enumerate() {
            let offset = index * 3;
            let last_in = last_values.get(offset).and_then(parse_finite);
            let last_out = last_values.get(offset + 1).and_then(parse_finite);
            let last_5xx = last_values.get(offset + 2).and_then(parse_finite);
            let delta_in = compute_counter_delta(record.total_in, last_in);
            let delta_out = compute_counter_delta(record.total_out, last_out);
            let delta_5xx = compute_counter_delta(record.error_5xx, last_5xx);

            if record.host.is_none() && record.stream.is_none() {
                global_delta_in = delta_in;
                global_delta_out = delta_out;
                global_delta_5xx = delta_5xx;
            }

            let key_in = traffic_key(
                user_id,
                "in",
                record.host.as_deref(),
                record.stream.as_deref(),
            );
            let key_out = traffic_key(
                user_id,
                "out",
                record.host.as_deref(),
                record.stream.as_deref(),
            );
            let key_5xx = error5xx_key(user_id, record.host.as_deref(), record.stream.as_deref());

            pipe.set(
                traffic_last_total_key(
                    user_id,
                    "in",
                    record.host.as_deref(),
                    record.stream.as_deref(),
                ),
                finite_number_string(record.total_in),
            )
            .ignore();
            pipe.set(
                traffic_last_total_key(
                    user_id,
                    "out",
                    record.host.as_deref(),
                    record.stream.as_deref(),
                ),
                finite_number_string(record.total_out),
            )
            .ignore();
            pipe.set(
                error5xx_last_total_key(user_id, record.host.as_deref(), record.stream.as_deref()),
                finite_number_string(record.error_5xx),
            )
            .ignore();

            pipe.zadd(&key_in, traffic_member(now_sec, delta_in), now_sec)
                .ignore();
            pipe.zadd(&key_out, traffic_member(now_sec, delta_out), now_sec)
                .ignore();
            pipe.zadd(&key_5xx, traffic_member(now_sec, delta_5xx), now_sec)
                .ignore();
            pipe.sadd(TRAFFIC_KEY_INDEX, &key_in).ignore();
            pipe.sadd(TRAFFIC_KEY_INDEX, &key_out).ignore();
            pipe.sadd(ERROR5XX_KEY_INDEX, &key_5xx).ignore();
            pipe.zrembyscore(&key_in, 0, expire_before_sec).ignore();
            pipe.zrembyscore(&key_out, 0, expire_before_sec).ignore();
            pipe.zrembyscore(&key_5xx, 0, expire_before_sec).ignore();
        }

        let _: () = pipe
            .query_async_named(&mut conn, "traffic.snapshot.persist")
            .await?;
        Ok((global_delta_in, global_delta_out, global_delta_5xx))
    }

    pub async fn cleanup_traffic_metrics(
        &self,
        keep_seconds: i64,
    ) -> crate::storage::StorageResult<usize> {
        let keep_seconds = keep_seconds.clamp(60, 365 * 24 * 3600);
        let expire_before_sec = chrono_like_now_seconds() - keep_seconds;
        let mut conn = self.conn();
        let traffic_keys: Vec<String> = conn.smembers(TRAFFIC_KEY_INDEX).await?;
        let error_keys: Vec<String> = conn.smembers(ERROR5XX_KEY_INDEX).await?;
        let keys = traffic_keys
            .iter()
            .chain(error_keys.iter())
            .filter(|key| !key.trim().is_empty())
            .cloned()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        if keys.is_empty() {
            return Ok(0);
        }
        let mut pipe = redis::pipe();
        for key in &keys {
            pipe.zrembyscore(key, 0, expire_before_sec).ignore();
        }
        let _: () = pipe
            .query_async_named(&mut conn, "traffic.retention.prune")
            .await?;
        self.cleanup_empty_traffic_metric_keys(&traffic_keys, TRAFFIC_KEY_INDEX)
            .await?;
        self.cleanup_empty_traffic_metric_keys(&error_keys, ERROR5XX_KEY_INDEX)
            .await?;
        Ok(keys.len())
    }

    async fn cleanup_empty_traffic_metric_keys(
        &self,
        keys: &[String],
        index_key: &str,
    ) -> crate::storage::StorageResult<()> {
        for chunk in keys.chunks(100) {
            let keys = chunk.to_vec();
            let index_key = index_key.to_string();
            self.manager
                .call(move |conn| {
                    let tx = conn.transaction_with_behavior(
                        tokio_rusqlite::rusqlite::TransactionBehavior::Immediate,
                    )?;
                    {
                        let mut exists = tx.prepare_cached(
                            "SELECT EXISTS(SELECT 1 FROM kv_zset WHERE key = ?1)",
                        )?;
                        let mut remove_index =
                            tx.prepare_cached("DELETE FROM kv_set WHERE key = ?1 AND member = ?2")?;
                        let mut remove_key =
                            tx.prepare_cached("DELETE FROM kv_keys WHERE key = ?1")?;
                        for key in keys.iter().filter(|key| !key.trim().is_empty()) {
                            if exists.query_row([key], |row| row.get::<_, bool>(0))? {
                                continue;
                            }
                            // Check and removal share a transaction, so a new
                            // sample cannot arrive between them and be deleted.
                            remove_index.execute([&index_key, key])?;
                            remove_key.execute([key])?;
                            if let Some(last_key) = traffic_last_total_key_for_metric_key(key) {
                                remove_key.execute([&last_key])?;
                            }
                        }
                    }
                    tx.execute(
                        "DELETE FROM kv_keys WHERE key = ?1
                         AND NOT EXISTS(SELECT 1 FROM kv_set WHERE key = ?1)",
                        [&index_key],
                    )?;
                    tx.commit()?;
                    Ok(())
                })
                .await?;
        }
        Ok(())
    }
}

pub(super) fn traffic_last_total_key_for_metric_key(key: &str) -> Option<String> {
    let key = key.trim();
    if let Some(rest) = key.strip_prefix("fn_knock:traffic:")
        && (rest.ends_with(":in") || rest.ends_with(":out"))
    {
        return Some(format!("fn_knock:traffic:last:{rest}"));
    }
    if let Some(rest) = key.strip_prefix("fn_knock:errors:")
        && rest.ends_with(":5xx")
    {
        return Some(format!("fn_knock:errors:last:{rest}"));
    }
    None
}
