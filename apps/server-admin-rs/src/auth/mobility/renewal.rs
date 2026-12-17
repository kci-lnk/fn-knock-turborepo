use super::*;

const RENEWAL_IO_BUDGET: std::time::Duration = std::time::Duration::from_millis(250);

pub(crate) async fn renew_browser_session(
    state: &AppState,
    session_id: &str,
    snapshot: &LoginSession,
) -> anyhow::Result<SessionRenewal> {
    let Some(expiration) = snapshot.sliding_expiration.as_ref() else {
        return Ok(SessionRenewal::Unchanged);
    };
    let now_ms = time_utils::now_ms();
    if let Some(current_ms) = snapshot
        .expires_at
        .as_deref()
        .and_then(time_utils::parse_iso_ms)
        && current_ms > now_ms
        && time_utils::parse_iso_ms(&expiration.absolute_expires_at)
            .is_some_and(|absolute| absolute > now_ms)
        && expiration.next_expiry_ms(current_ms, now_ms).is_none()
        && !expiration.cookie_refresh_due(
            &snapshot.login_time,
            snapshot.browser_cookie_refreshed_at_ms,
            now_ms,
        )
    {
        return Ok(SessionRenewal::Unchanged);
    }
    let store = &state.storage.store;
    let deadline = crate::auth::diagnostics::refresh_deadline();
    let renew = async {
        let Some(_gate) =
            acquire_auth_mobility_session_mutation_lease_until(state, session_id, deadline).await?
        else {
            anyhow::bail!("session renewal budget exhausted");
        };
        Ok::<_, anyhow::Error>(
            store
                .renew_login_session_until(session_id, deadline)
                .await?,
        )
    };
    match time::timeout_at(deadline, renew).await {
        Ok(Ok(renewal)) => return Ok(renewal),
        Ok(Err(error)) => {
            tracing::warn!(%error, %session_id, "could not persist login session renewal")
        }
        Err(_) => tracing::warn!(%session_id, "login session renewal exhausted its write budget"),
    }
    // A failed optional write cannot invalidate an authorization that still
    // has a live session. Recheck authority so a concurrent revocation wins.
    let current = time::timeout(RENEWAL_IO_BUDGET, store.get_session(session_id)).await??;
    Ok(
        if current.as_ref().is_some_and(|session| {
            !crate::auth::login_session_has_expired(session)
                && session.ip == snapshot.ip
                && session.credential_id == snapshot.credential_id
                && session.subdomain_access == snapshot.subdomain_access
                && session.grant_type == snapshot.grant_type
                && session.login_time == snapshot.login_time
        }) {
            SessionRenewal::Unchanged
        } else {
            SessionRenewal::Expired
        },
    )
}

pub(crate) fn schedule_follow_session_grant_renewal(
    state: &AppState,
    session_id: &str,
    snapshot: &LoginSession,
) {
    if is_follow_session_auto_grant(snapshot) {
        let task_state = state.clone();
        let session_id = session_id.to_owned();
        state.spawn_background("session-grant-renewal", async move {
            if let Err(error) = renew_follow_session_grants(&task_state, &session_id).await {
                tracing::warn!(%error, %session_id, "could not extend session IP grants");
            }
        });
    }
}

async fn renew_follow_session_grants(state: &AppState, session_id: &str) -> anyhow::Result<()> {
    // Only the successful session writer locks the secondary grants. Reload
    // under the lease in case the session moved or was revoked before it won.
    let Some(lease) = acquire_auth_mobility_session_mutation_lease(state, session_id).await? else {
        anyhow::bail!("Timed out waiting for session grant renewal lock");
    };
    let result = async {
        if let Some(session) = state.storage.store.get_session(session_id).await?
            && is_follow_session_auto_grant(&session)
        {
            renew_follow_session_grants_locked(state, session_id, &session, &lease).await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = lease.release().await {
        tracing::warn!(%error, %session_id, "failed to release session grant renewal lock");
    }
    result
}

async fn renew_follow_session_grants_locked(
    state: &AppState,
    session_id: &str,
    session: &LoginSession,
    lease: &AuthMobilitySessionMutationLease,
) -> anyhow::Result<()> {
    let Some(expires_at) = parse_iso_unix(session.expires_at.as_deref()) else {
        return Ok(());
    };
    let store = &state.storage.store;
    let settings = AuthCredentialSettings::from_config(&store.config_snapshot());
    let now = now_seconds();
    let record_deadlines = if settings.session_ip_mobility_enabled {
        let window = settings.session_ip_mobility_window_seconds;
        store
            .list_auth_mobility_recent_active_ip_details(session_id, now - window)
            .await?
            .into_iter()
            .filter_map(parse_active_ip_detail)
            .filter_map(|detail| {
                let deadline = expires_at.min(detail.last_seen_at + window);
                Some((detail.whitelist_record_id?, deadline))
            })
            .collect()
    } else {
        session
            .post_login_ip_grant_record_id
            .iter()
            .map(|id| (id.clone(), expires_at))
            .collect::<Vec<_>>()
    };

    let mut changed = false;
    for (record_id, deadline) in record_deadlines {
        let Some(record) = store.get_whitelist_record(&record_id).await? else {
            continue;
        };
        if record.source != "auto"
            || !record.is_active()
            || !record
                .expire_at
                .is_some_and(|previous| previous > now && previous < deadline)
        {
            continue;
        }
        if !lease.ensure_valid().await? {
            break;
        }
        let mut extended = record.clone();
        extended.expire_at = Some(deadline);
        changed |= store
            .replace_whitelist_record_if_current(&record, &extended, Some(session_id))
            .await?;
    }
    if changed {
        whitelist::sync_reverse_proxy_trusted_ips(state).await;
        state.request_whitelist_maintenance();
    }
    Ok(())
}
