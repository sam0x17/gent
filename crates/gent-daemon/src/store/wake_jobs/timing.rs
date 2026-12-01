use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike};
use chrono_tz::Tz;
use croner::{Cron, CronError};
use gent_protocol::wake_schedule::{
    MAX_EXPRESSION_BYTES, MAX_TIMESTAMP_BYTES, MAX_TIMEZONE_BYTES, Schedule,
};

pub(super) fn on_start(schedule: &Schedule) -> bool {
    matches!(schedule, Schedule::Cron { expression, .. } if expression.trim().eq_ignore_ascii_case("@reboot"))
}

pub(super) fn first(schedule: &Schedule, now: i64) -> Result<Option<i64>> {
    if let Schedule::Once { at } = schedule {
        ensure!(
            at.len() <= MAX_TIMESTAMP_BYTES,
            "wake timestamp exceeds {MAX_TIMESTAMP_BYTES} bytes"
        );
        let at = DateTime::parse_from_rfc3339(at)
            .context("expected an RFC 3339 timestamp with an offset")?;
        // Delivery has whole-second precision. Round up so it never runs early.
        let due = at.timestamp() + i64::from(at.timestamp_subsec_nanos().div_ceil(1_000_000_000));
        ensure!(due > now, "one-time wake must be in the future");
        return Ok(Some(due));
    }
    let next = following(schedule, now, now)?;
    ensure!(
        next.is_some() || on_start(schedule),
        "schedule has no representable future occurrence"
    );
    Ok(next)
}

pub(super) fn following(schedule: &Schedule, due: i64, now: i64) -> Result<Option<i64>> {
    let after = now.max(due);
    match schedule {
        Schedule::Once { .. } => Ok(None),
        Schedule::Interval { seconds } => {
            ensure!(*seconds > 0, "interval seconds must be positive");
            let remaining = seconds - after.abs_diff(due) % seconds;
            Ok(after.checked_add_unsigned(remaining))
        }
        Schedule::Cron {
            expression,
            timezone,
        } => {
            ensure!(
                expression.len() <= MAX_EXPRESSION_BYTES,
                "cron expression exceeds {MAX_EXPRESSION_BYTES} bytes"
            );
            ensure!(
                timezone.len() <= MAX_TIMEZONE_BYTES,
                "cron timezone exceeds {MAX_TIMEZONE_BYTES} bytes"
            );
            let zone: Tz = timezone.parse().context("unknown IANA timezone")?;
            if on_start(schedule) {
                return Ok(None);
            }
            let expression = if expression.trim().eq_ignore_ascii_case("@midnight") {
                "@daily"
            } else {
                expression.as_str()
            };
            let pattern: Cron = expression.parse().context("invalid cron expression")?;
            let start = DateTime::from_timestamp(after, 0).context("invalid cron start time")?;
            ensure!(
                (croner::YEAR_LOWER_LIMIT..=croner::YEAR_UPPER_LIMIT).contains(&start.year()),
                "cron start time is outside the supported year range"
            );
            match pattern.find_next_occurrence(&start.with_timezone(&zone), false) {
                Ok(next) => Ok(Some(next.timestamp())),
                Err(CronError::TimeSearchLimitExceeded) => Ok(None),
                Err(error) => Err(error).context("cannot compute next cron occurrence"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(at: &str) -> i64 {
        DateTime::parse_from_rfc3339(at).unwrap().timestamp()
    }

    fn matches(expression: &str, zone: &str, start: &str, next: &str) {
        let schedule = Schedule::Cron {
            expression: expression.into(),
            timezone: zone.into(),
        };
        assert_eq!(
            first(&schedule, ts(start)).unwrap(),
            Some(ts(next)),
            "{expression}"
        );
        assert_eq!(
            following(&schedule, ts(start) - 3600, ts(start)).unwrap(),
            Some(ts(next))
        );
    }

    #[test]
    fn one_time_uses_offset_and_rounds_up_to_a_future_second() {
        let now = ts("2030-01-02T09:00:00Z");
        let once = |at: &str| Schedule::Once { at: at.into() };
        let s = once("2030-01-02T04:00:00.1-05:00");
        assert_eq!(first(&s, now).unwrap(), Some(now + 1));
        assert_eq!(following(&s, now + 1, now + 100).unwrap(), None);
        for bad in [
            "2030-01-02T04:00:00-05:00",
            "1990-01-01T00:00:00Z",
            "2030-01-02T11:00:00",
            "tomorrow",
        ] {
            assert!(first(&once(bad), now).is_err(), "{bad}");
        }
    }

    #[test]
    fn interval_coalesces_without_drifting_or_overflowing() {
        let s = Schedule::default();
        assert_eq!(first(&s, 43).unwrap(), Some(1843));
        for (now, expected) in [(43, 3643), (1843, 3643), (5442, 5443), (5443, 7243)] {
            assert_eq!(following(&s, 1843, now).unwrap(), Some(expected));
        }
        for seconds in [0, u64::MAX] {
            let s = Schedule::Interval { seconds };
            assert!(first(&s, 0).is_err());
        }
        let s = Schedule::Interval { seconds: u64::MAX };
        assert_eq!(first(&s, i64::MIN).unwrap(), Some(i64::MAX));
        assert_eq!(
            following(&s, i64::MIN, i64::MAX - 1).unwrap(),
            Some(i64::MAX)
        );
        assert_eq!(following(&s, i64::MIN, i64::MAX).unwrap(), None);
    }

    #[test]
    fn unix_fields_names_lists_steps_and_day_extensions() {
        let start = "2026-01-01T00:00:00Z";
        for (expr, next) in [
            ("5-15/5 8,12 * JAN MON-FRI", "2026-01-01T08:05:00Z"),
            ("0 0 13 * FRI", "2026-01-02T00:00:00Z"),
            ("0 0 13 * +FRI", "2026-02-13T00:00:00Z"),
            ("0 9 L * ?", "2026-01-31T09:00:00Z"),
            ("0 9 3W * *", "2026-01-02T09:00:00Z"),
            ("0 9 * * MON#2", "2026-01-12T09:00:00Z"),
            ("0 9 * * FRI#L", "2026-01-30T09:00:00Z"),
            ("0 0 * * 7", "2026-01-04T00:00:00Z"),
            ("@weekly", "2026-01-04T00:00:00Z"),
            ("0 0 29 FEB *", "2028-02-29T00:00:00Z"),
        ] {
            matches(expr, "UTC", start, next);
        }
    }

    #[test]
    fn midnight_and_daily_use_the_scheduled_timezone() {
        for alias in ["@daily", "@midnight", "  @MiDnIgHt "] {
            matches(
                alias,
                "Asia/Kathmandu",
                "2026-06-01T18:14:59Z",
                "2026-06-02T00:00:00+05:45",
            );
        }
    }

    #[test]
    fn optional_seconds_and_year_deliver_the_last_occurrence() {
        let start = "2026-01-01T00:00:00Z";
        matches("*/7 * * * * *", "UTC", start, "2026-01-01T00:00:07Z");
        let schedule = Schedule::Cron {
            expression: "5 0 0 1 JAN * 2026".into(),
            timezone: "UTC".into(),
        };
        let due = first(&schedule, ts(start)).unwrap().unwrap();
        assert_eq!(due, ts(start) + 5);
        assert_eq!(following(&schedule, due, due).unwrap(), None);
        assert_eq!(
            following(&schedule, due, ts("2030-01-01T00:00:00Z")).unwrap(),
            None
        );
        assert!(first(&schedule, due).is_err());
    }

    #[test]
    fn reboot_waits_for_service_start_and_validates_its_zone() {
        let mut s = Schedule::Cron {
            expression: "  @ReBoOt ".into(),
            timezone: "Europe/Paris".into(),
        };
        assert!(on_start(&s));
        assert!(!on_start(&Schedule::default()));
        assert_eq!(first(&s, 5).unwrap(), None);
        assert_eq!(following(&s, 5, 900).unwrap(), None);
        if let Schedule::Cron { timezone, .. } = &mut s {
            *timezone = "Bad/Timezone".into()
        }
        assert!(first(&s, 5).is_err());
        assert!(following(&s, 5, 900).is_err());
    }

    #[test]
    fn wall_clock_cron_handles_both_dst_transitions() {
        let zone = "America/New_York";
        // The missing 02:30 fires at 03:00. A fixed 01:30 fires once in the fold.
        matches(
            "30 2 * * *",
            zone,
            "2026-03-08T06:55:00Z",
            "2026-03-08T07:00:00Z",
        );
        matches(
            "30 1 * * *",
            zone,
            "2026-11-01T04:30:00Z",
            "2026-11-01T05:30:00Z",
        );
        matches(
            "30 1 * * *",
            zone,
            "2026-11-01T05:30:00Z",
            "2026-11-02T06:30:00Z",
        );
        // Stepped jobs can run on both passes through a repeated hour.
        matches(
            "*/30 * * * *",
            zone,
            "2026-11-01T05:30:00Z",
            "2026-11-01T06:00:00Z",
        );
    }

    #[test]
    fn rejects_invalid_zones_expressions_and_unreachable_dates() {
        let now = ts("2026-01-01T00:00:00Z");
        for (expression, zone) in [
            ("* * * * *", "PST8"),
            ("0 0 0 * * * * *", "UTC"),
            ("0 0 0 1 JAN * 1990", "UTC"),
            ("@reboot", "Invalid/Zone"),
            ("@reboot 9", "UTC"),
            ("@midnightly", "UTC"),
            ("99 * * * *", "UTC"),
            ("*/0 * * * *", "UTC"),
            ("0 0 30 FEB *", "UTC"),
        ] {
            assert!(
                first(
                    &Schedule::Cron {
                        expression: expression.into(),
                        timezone: zone.into()
                    },
                    now
                )
                .is_err(),
                "{expression} {zone}"
            );
        }
        assert!(
            first(
                &Schedule::Cron {
                    expression: "* * * * *".into(),
                    timezone: "UTC".into()
                },
                i64::MAX
            )
            .is_err()
        );
    }

    #[test]
    fn bounds_raw_schedule_fields_before_trimming_or_parsing() {
        let cron = |expression: String, timezone: String| Schedule::Cron {
            expression,
            timezone,
        };
        let limit = format!("{:>width$}", "@reboot", width = MAX_EXPRESSION_BYTES);
        assert_eq!(first(&cron(limit.clone(), "UTC".into()), 0).unwrap(), None);
        assert!(first(&cron(format!(" {limit}"), "UTC".into()), 0).is_err());
        let error = first(
            &cron("@reboot".into(), "é".repeat(MAX_TIMEZONE_BYTES / 2 + 1)),
            0,
        )
        .unwrap_err();
        assert!(error.to_string().contains("exceeds"));
        let at = format!("2030-01-01T00:00:00.{}Z", "0".repeat(MAX_TIMESTAMP_BYTES));
        assert!(
            first(&Schedule::Once { at }, 0)
                .unwrap_err()
                .to_string()
                .contains("exceeds")
        );
    }
}
