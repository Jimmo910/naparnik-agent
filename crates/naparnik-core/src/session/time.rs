//! UTC time formatting for journals and session ids, without a date-time dependency.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::preamble::civil_from_days;

/// Broken-down UTC time of a [`SystemTime`] (times before 1970 count as 1970-01-01T00:00:00).
struct Utc {
    year: i64,
    month: u32,
    day: u32,
    hour: u64,
    minute: u64,
    second: u64,
    millis: u32,
}

fn utc(time: SystemTime) -> Utc {
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX / 2);
    let (year, month, day) = civil_from_days(days);
    let rest = secs % 86_400;
    Utc {
        year,
        month,
        day,
        hour: rest / 3600,
        minute: rest % 3600 / 60,
        second: rest % 60,
        millis: since.subsec_millis(),
    }
}

/// RFC 3339 in UTC with milliseconds: `2026-12-18T10:20:30.123Z`.
pub fn format_rfc3339(time: SystemTime) -> String {
    let t = utc(time);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        t.year, t.month, t.day, t.hour, t.minute, t.second, t.millis
    )
}

/// The compact UTC form used in session ids: `20261218T102030Z`.
pub fn format_compact(time: SystemTime) -> String {
    let t = utc(time);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn at(secs: u64, millis: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs) + Duration::from_millis(millis)
    }

    #[test]
    fn rfc3339_and_compact_forms() {
        assert_eq!(format_rfc3339(at(0, 0)), "1970-01-01T00:00:00.000Z");
        // 2026-12-18T10:20:30Z
        let t = at(1_797_589_230, 45);
        assert_eq!(format_rfc3339(t), "2026-12-18T10:20:30.045Z");
        assert_eq!(format_compact(t), "20261218T102030Z");
        // Leap day, last second of the day.
        let t = at(951_868_799, 999);
        assert_eq!(format_rfc3339(t), "2000-02-29T23:59:59.999Z");
        assert_eq!(format_compact(t), "20000229T235959Z");
        // Before the epoch: clamped.
        let before = UNIX_EPOCH - Duration::from_secs(10);
        assert_eq!(format_compact(before), "19700101T000000Z");
    }
}
