//! `naparnik budget`.

use std::io::Write as _;
use std::time::Duration;

use jiff::tz::TimeZone;
use naparnik_api::{Budget, BudgetLimit, Client, ErrorKind};
use naparnik_core::display::sanitize;
use naparnik_core::time::local_time;

use crate::context::Context;
use crate::errors::EXIT_OK;
use crate::text;

pub async fn run(ctx: &Context, json: bool) -> anyhow::Result<u8> {
    if json {
        let client = ctx.budget_probe(ctx.key()?.key)?;
        let measured = client.measured_budget().await?;
        let line = ctx.budget_file().record(&measured)?;
        std::io::stdout().lock().write_all(&line)?;
    } else {
        let client = ctx.client()?;
        let budget = client.budget().await?;
        print!("{}", render(&budget));
    }
    Ok(EXIT_OK)
}

/// How long the reset time is waited for after a budget error.
pub const RESET_FETCH_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether a turn that ended with this error is followed by the reset time from `/budget`: the
/// server's 402 `budget_exceeded` and 429. The engine's own stop already names the reset time.
pub fn wants_reset_time(kind: ErrorKind, message: &str) -> bool {
    matches!(kind, ErrorKind::BudgetExceeded | ErrorKind::RateLimited)
        && !message.contains(text::BUDGET_RESETS)
}

/// `Лимиты ключа: за 5 часов 100 % (сброс ...); за неделю 3 % (сброс не назначен)`, reset times
/// in the local time zone.
pub fn reset_line(budget: &Budget) -> String {
    reset_line_in(budget, &TimeZone::system())
}

/// [`reset_line`] with reset times in `tz`.
fn reset_line_in(budget: &Budget, tz: &TimeZone) -> String {
    format!(
        "{} {} {}; {} {}",
        text::BUDGET_RESET_NOTE,
        text::BUDGET_5H,
        limit_line_in(budget.limits.sliding_5h.as_ref(), tz),
        text::BUDGET_WEEK,
        limit_line_in(budget.limits.weekly.as_ref(), tz),
    )
}

/// [`reset_line`] of the current budget; `None` when it cannot be fetched within
/// [`RESET_FETCH_TIMEOUT`] (best effort).
pub async fn reset_note(client: &Client) -> Option<String> {
    match tokio::time::timeout(RESET_FETCH_TIMEOUT, client.budget()).await {
        Ok(Ok(budget)) => Some(reset_line(&budget)),
        _ => None,
    }
}

/// The two limits, one per line, reset times in the local time zone.
pub fn render(budget: &Budget) -> String {
    let tz = TimeZone::system();
    let row = |label: &str, limit: Option<&BudgetLimit>| {
        format!(
            "  {:<11} {}\n",
            format!("{label}:"),
            limit_line_in(limit, &tz)
        )
    };
    format!(
        "{}\n{}{}",
        text::BUDGET_TITLE,
        row(text::BUDGET_5H, budget.limits.sliding_5h.as_ref()),
        row(text::BUDGET_WEEK, budget.limits.weekly.as_ref()),
    )
}

/// `12.3 % (сброс 2026-12-18 03:43)`: the reset time in the local time zone.
pub fn limit_line(limit: Option<&BudgetLimit>) -> String {
    limit_line_in(limit, &TimeZone::system())
}

/// [`limit_line`] with the reset time in `tz`.
fn limit_line_in(limit: Option<&BudgetLimit>, tz: &TimeZone) -> String {
    let Some(limit) = limit else {
        return text::BUDGET_UNKNOWN.to_owned();
    };
    let reset = reset_text(limit, tz);
    format!("{} % ({reset})", percent(limit.used_percent))
}

/// `сброс 2026-12-18 03:43`, or that there is none.
pub fn reset_text(limit: &BudgetLimit, tz: &TimeZone) -> String {
    match limit.resets_at.as_deref() {
        Some(at) => format!("{} {}", text::BUDGET_RESETS, sanitize(&local_time(at, tz))),
        None => text::BUDGET_NO_RESET.to_owned(),
    }
}

fn percent(value: f64) -> String {
    let rounded = format!("{value:.2}");
    let trimmed = rounded.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::Offset;

    /// UTC+7, no daylight saving time.
    fn plus7() -> TimeZone {
        TimeZone::fixed(Offset::constant(7))
    }

    #[test]
    fn reset_time_is_fetched_only_for_server_budget_errors_without_one() {
        assert!(wants_reset_time(
            ErrorKind::BudgetExceeded,
            "402 budget_exceeded"
        ));
        assert!(wants_reset_time(ErrorKind::RateLimited, "429"));
        assert!(!wants_reset_time(
            ErrorKind::BudgetExceeded,
            "лимит почти исчерпан: лимит за 5 часов израсходован на 98 % (сброс 2026-12-17)"
        ));
        assert!(!wants_reset_time(ErrorKind::Server, "500"));
    }

    #[test]
    fn reset_line_names_both_limits() {
        let budget: Budget = serde_json::from_value(serde_json::json!({"limits": {
            "sliding_5h": {"used_percent": 100.0, "resets_at": "2026-12-17T20:43:00.252105+00:00"},
            "weekly": {"used_percent": 3.0, "resets_at": null}}}))
        .unwrap();
        assert_eq!(
            reset_line_in(&budget, &plus7()),
            "Лимиты ключа: за 5 часов 100 % (сброс 2026-12-18 03:43); за неделю 3 % (сброс не назначен)"
        );
    }

    #[test]
    fn formats_limits() {
        let full = BudgetLimit {
            used_percent: 12.5,
            resets_at: Some("2026-12-17T20:43:00.252105+00:00".into()),
        };
        assert_eq!(
            limit_line_in(Some(&full), &plus7()),
            "12.5 % (сброс 2026-12-18 03:43)"
        );
        // Another zone, another clock: the time is converted, not only the offset dropped.
        let minus5 = TimeZone::fixed(Offset::constant(-5));
        assert_eq!(
            limit_line_in(Some(&full), &minus5),
            "12.5 % (сброс 2026-12-17 15:43)"
        );
        let none = BudgetLimit {
            used_percent: 0.0,
            resets_at: None,
        };
        assert_eq!(
            limit_line_in(Some(&none), &plus7()),
            "0 % (сброс не назначен)"
        );
        assert_eq!(limit_line_in(None, &plus7()), "нет данных");
        let z = BudgetLimit {
            used_percent: 0.07,
            resets_at: Some("2026-12-17T20:43:00Z".into()),
        };
        assert_eq!(
            limit_line_in(Some(&z), &plus7()),
            "0.07 % (сброс 2026-12-18 03:43)"
        );
        let odd = BudgetLimit {
            used_percent: 100.0,
            resets_at: Some("soon".into()),
        };
        assert_eq!(limit_line_in(Some(&odd), &plus7()), "100 % (сброс soon)");
    }
}
