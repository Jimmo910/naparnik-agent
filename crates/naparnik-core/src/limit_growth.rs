//! What a turn took of the key's limits: [`Event::Budget`] says how much each limit grew since
//! the reading before it, and the front ends put [`note`] after the figure.

use naparnik_api::{Budget, BudgetLimit};

use crate::protocol::Event;

impl Event {
    /// [`Event::Budget`] for the reading `now`; `before` is the previous reading, if there was
    /// one. A limit the service does not report reads as 0 and has no growth.
    pub(crate) fn budget(now: &Budget, before: Option<&Budget>) -> Self {
        let used = |limit: Option<&BudgetLimit>| limit.map(|l| l.used_percent);
        let h5 = used(now.limits.sliding_5h.as_ref());
        let week = used(now.limits.weekly.as_ref());
        let before = before.map(|b| &b.limits);
        Self::Budget {
            sliding_5h_percent: h5.unwrap_or(0.0),
            weekly_percent: week.unwrap_or(0.0),
            sliding_5h_growth: growth(used(before.and_then(|l| l.sliding_5h.as_ref())), h5),
            weekly_growth: growth(used(before.and_then(|l| l.weekly.as_ref())), week),
        }
    }
}

/// How much a limit grew from `before` to `now`, in percent, counted on the two decimals the
/// figures are shown with, so that the earlier figure plus the growth is the later one. `None`:
/// a reading is missing, or the shown figure did not go up (a window that moved on starts anew).
fn growth(before: Option<f64>, now: Option<f64>) -> Option<f64> {
    let hundredths = |percent: f64| (percent * 100.0).round();
    let grown = hundredths(now?) - hundredths(before?);
    (grown > 0.0).then_some(grown / 100.0)
}

/// ` (+0.4)` after the figure of a limit that grew, nothing otherwise.
pub fn note(growth: Option<f64>) -> String {
    growth.map_or_else(String::new, |growth| {
        let shown = format!("{growth:.2}");
        let shown = shown.trim_end_matches('0').trim_end_matches('.');
        format!(" (+{shown})")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_growth_that_would_read_as_zero_is_none() {
        assert_eq!(growth(Some(10.0), Some(10.4)), Some(0.4));
        assert_eq!(growth(Some(10.0), Some(10.004)), None);
        assert_eq!(growth(Some(10.0), Some(10.0)), None);
        assert_eq!(growth(Some(10.4), Some(10.0)), None);
        assert_eq!(growth(None, Some(10.0)), None);
        assert_eq!(growth(Some(10.0), None), None);
    }

    #[test]
    fn the_note_reads_like_the_figure_it_follows() {
        assert_eq!(note(Some(0.4)), " (+0.4)");
        assert_eq!(note(Some(0.05)), " (+0.05)");
        assert_eq!(note(Some(10.0)), " (+10)");
        assert_eq!(note(None), "");
    }
}
