//! Times as the user reads them. One formatter for the reset times of the key's limits: the
//! engine's budget warnings and stops, `/status`, `/budget` and `naparnik budget` all show the
//! same local time.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// `2026-12-17T20:43:00.123456+00:00` -> `2026-12-18 03:43` in a zone of +07:00 (to the minute,
/// no offset: it is the reader's own time); anything that is not such a time is returned as is.
pub fn local_time(at: &str, tz: &TimeZone) -> String {
    let Ok(timestamp) = at.parse::<Timestamp>() else {
        return at.to_owned();
    };
    let local = timestamp.to_zoned_datetime(tz.clone());
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.year(),
        local.month(),
        local.day(),
        local.hour(),
        local.minute()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::Offset;

    #[test]
    fn converts_to_the_zone_and_drops_the_offset() {
        let at = "2026-12-17T20:43:00.252105+00:00";
        let plus7 = TimeZone::fixed(Offset::constant(7));
        assert_eq!(local_time(at, &plus7), "2026-12-18 03:43");
        let minus5 = TimeZone::fixed(Offset::constant(-5));
        assert_eq!(local_time(at, &minus5), "2026-12-17 15:43");
        assert_eq!(
            local_time("2026-12-17T20:43:00Z", &plus7),
            "2026-12-18 03:43"
        );
        assert_eq!(local_time("soon", &plus7), "soon");
    }
}
