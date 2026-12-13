use super::GatewayLogQuery;
use time::{Date, macros::format_description};

pub(super) fn validate(query: &GatewayLogQuery) -> anyhow::Result<Option<(Date, Date)>> {
    anyhow::ensure!(
        query
            .order
            .as_deref()
            .is_none_or(|value| matches!(value, "asc" | "desc")),
        "invalid order"
    );
    let parse = |value: &str| -> anyhow::Result<Date> {
        anyhow::ensure!(value.len() == 10, "invalid date; expected YYYY-MM-DD");
        Ok(Date::parse(
            value,
            format_description!("[year]-[month]-[day]"),
        )?)
    };
    match (&query.from, &query.to) {
        (None, None) => {
            if let Some(date) = &query.date {
                parse(date)?;
            }
            Ok(None)
        }
        (Some(from), Some(to)) => {
            anyhow::ensure!(query.date.is_none(), "from/to cannot be combined with date");
            let (from, to) = (parse(from)?, parse(to)?);
            anyhow::ensure!(
                from <= to && (to - from).whole_days() < 30,
                "date range must contain 1 to 30 days"
            );
            Ok(Some((from, to)))
        }
        _ => anyhow::bail!("from and to must be supplied together"),
    }
}

pub(super) fn apply_context_window(query: &mut GatewayLogQuery) -> anyhow::Result<()> {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    match (&query.start_at, &query.end_at) {
        (None, None) => Ok(()),
        (Some(start), Some(end)) => {
            anyhow::ensure!(
                query.from.is_none()
                    && query.to.is_none()
                    && query.date.is_none()
                    && query.trace_id.is_none()
                    && query
                        .client_ip
                        .as_deref()
                        .is_some_and(|ip| ip.parse::<std::net::IpAddr>().is_ok()),
                "context requires a client IP without date or trace filters"
            );
            let a = OffsetDateTime::parse(start, &Rfc3339)?;
            let b = OffsetDateTime::parse(end, &Rfc3339)?;
            anyhow::ensure!(
                a <= b && b - a <= time::Duration::hours(2),
                "invalid context window"
            );
            query.from = Some(start.clone());
            query.to = Some(end.clone());
            Ok(())
        }
        _ => anyhow::bail!("start_at and end_at must be supplied together"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_window_requires_ip_and_bounded_pair() {
        let mut q = GatewayLogQuery {
            start_at: Some("2026-01-01T23:55:00Z".into()),
            ..Default::default()
        };
        assert!(apply_context_window(&mut q).is_err());
        q.end_at = Some("2026-01-02T00:05:00Z".into());
        assert!(apply_context_window(&mut q).is_err());
        q.client_ip = Some("::1".into());
        assert!(apply_context_window(&mut q).is_ok());
        assert_eq!(q.from, q.start_at);
        q.from = None;
        q.to = None;
        q.end_at = Some("2026-01-02T02:05:00Z".into());
        assert!(apply_context_window(&mut q).is_err());
    }
    #[test]
    fn validates_calendar_dates_and_inclusive_thirty_day_limit() {
        for (from, to, valid) in [
            ("2026-01-01", "2026-01-30", true),
            ("2026-01-01", "2026-01-31", false),
            ("2026-02-29", "2026-03-01", false),
            ("2026-03-02", "2026-03-01", false),
        ] {
            let query = GatewayLogQuery {
                from: Some(from.into()),
                to: Some(to.into()),
                ..Default::default()
            };
            assert_eq!(validate(&query).is_ok(), valid);
        }
        assert!(
            validate(&GatewayLogQuery {
                from: Some("2026-01-01".into()),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            validate(&GatewayLogQuery {
                date: Some("2026-01-01".into()),
                from: Some("2026-01-01".into()),
                to: Some("2026-01-01".into()),
                ..Default::default()
            })
            .is_err()
        );
    }
}
