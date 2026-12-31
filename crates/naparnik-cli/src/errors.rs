//! Exit codes and turning errors into messages for the user.

use std::time::Duration;

use naparnik_api::{ApiError, ErrorKind};
use naparnik_core::config::SystemEnv;
use naparnik_core::display::sanitize;
use naparnik_core::protocol::Event;

mod text;

use crate::{proxy, text as common};

/// The turn finished.
pub const EXIT_OK: u8 = 0;
/// Any error.
pub const EXIT_ERROR: u8 = 1;
/// `exec`: the turn completed, but the model's work was limited by a permission denial: at least
/// one call of this run was refused (by the rules, by the mode in a run without an interface, or
/// by the user), i.e. the sum of `denied_calls` of the run's `turn_completed` events is above 0.
pub const EXIT_DENIED: u8 = 2;
/// `exec`: the turn was not run or ended for the key's budget: the engine's stop at
/// `budget.stop_percent` (unless `--ignore-budget`), or the server's 402 `budget_exceeded`.
pub const EXIT_BUDGET: u8 = 3;
/// `exec --output-schema`: the model's answer does not fit the schema, also after the repairs.
pub const EXIT_SCHEMA: u8 = 4;
/// Interrupted with Ctrl+C.
pub const EXIT_INTERRUPTED: u8 = 130;

pub(crate) fn display_message(message: &str) -> String {
    sanitize(&message.replace("\r\n", "\n")).into_owned()
}

/// The context chain, with API errors explained.
pub fn render(err: &anyhow::Error) -> String {
    let mut parts = Vec::new();
    for cause in err.chain() {
        if let Some(api) = cause.downcast_ref::<ApiError>() {
            parts.push(describe_api_error(api));
            break;
        }
        parts.push(display_message(&cause.to_string()));
    }
    parts.join(": ")
}

/// An API error with what to do about it. The wait the server asked for (HTTP 429) is part of the
/// advice here: only this call has the error's own data, the event paths carry the text alone.
pub fn describe_api_error(e: &ApiError) -> String {
    display_message(&describe(e.kind(), &e.to_string(), e.retry_after(), None))
}

pub fn describe_api_error_at(e: &ApiError, server: &str) -> String {
    let hint = proxy::advice(&SystemEnv, Some(server));
    display_message(&describe(
        e.kind(),
        &e.to_string(),
        e.retry_after(),
        Some(&hint),
    ))
}

/// An error of `kind` with the text `e` and what to do about it (also for the engine's
/// `Event::Error`, which carries the kind and the text). `hint` is the caller's own advice for a
/// network error; without it the proxy advice comes from the environment.
pub fn describe_with_hint(kind: ErrorKind, e: &str, hint: Option<&str>) -> String {
    describe(kind, e, None, hint)
}

/// The advice of `kind` for the text `e`; `wait` is the server's `Retry-After` when the caller has
/// it (see [`ApiError::retry_after`]), otherwise the advice names no number.
fn describe(kind: ErrorKind, e: &str, wait: Option<Duration>, hint: Option<&str>) -> String {
    match kind {
        ErrorKind::Unauthorized => {
            format!("{} ({e}). {}", common::KEY_REJECTED, common::LOGIN_HINT)
        }
        ErrorKind::BudgetExceeded => format!("{e}. {}", common::BUDGET_EXCEEDED_HINT),
        ErrorKind::NoActiveTariff => {
            format!("{} ({e}). {}", common::NO_TARIFF, common::NO_TARIFF_HINT)
        }
        ErrorKind::AccessDenied => format!("{e}. {}", common::ACCESS_DENIED_HINT),
        ErrorKind::RateLimited => format!("{e}. {}", text::rate_limited(wait)),
        ErrorKind::Server => format!("{e}. {}", common::SERVER_ERROR_HINT),
        ErrorKind::NotFound => format!("{} ({e})", common::NOT_FOUND_HINT),
        ErrorKind::Conflict => format!("{} ({e})", common::CONFLICT_HINT),
        ErrorKind::Network | ErrorKind::Timeout => {
            let proxy = hint.map_or_else(|| proxy::advice(&SystemEnv, None), str::to_owned);
            format!("{e}. {}. {proxy}", common::NETWORK_HINT)
        }
        _ => e.to_owned(),
    }
}

/// The TUI shows the text of an error event as it is, so the advice goes into the event. The line
/// dialogue, `exec` and ACP call [`describe_with_hint`] themselves.
pub fn with_advice(event: Event, hint: Option<&str>) -> Event {
    match event {
        Event::Error { kind, message } => Event::Error {
            kind,
            message: describe_with_hint(kind, &message, hint),
        },
        other => other,
    }
}

/// Every kind of error, as a chain: a new one does not compile until it has its place here.
#[cfg(test)]
pub(crate) fn every_kind() -> impl Iterator<Item = ErrorKind> {
    use ErrorKind::{
        AccessDenied, BudgetExceeded, Conflict, Decode, InsufficientContext, Network,
        NoActiveTariff, NotFound, Other, RateLimited, Server, Timeout, Unauthorized, Validation,
    };
    std::iter::successors(Some(Unauthorized), |kind| match kind {
        Unauthorized => Some(BudgetExceeded),
        BudgetExceeded => Some(NoActiveTariff),
        NoActiveTariff => Some(AccessDenied),
        AccessDenied => Some(NotFound),
        NotFound => Some(Conflict),
        Conflict => Some(Validation),
        Validation => Some(InsufficientContext),
        InsufficientContext => Some(RateLimited),
        RateLimited => Some(Server),
        Server => Some(Network),
        Network => Some(Timeout),
        Timeout => Some(Decode),
        Decode => Some(Other),
        Other => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context as _;
    use std::time::Duration;

    #[test]
    fn unauthorized_mentions_login() {
        let e = ApiError::from_http_body(
            401,
            br#"{"error":"Invalid token","error_type":"invalid_token"}"#,
        );
        let err = Err::<(), _>(e).context("создание диалога").unwrap_err();
        let shown = render(&err);
        assert!(shown.starts_with("создание диалога: "), "{shown}");
        assert!(shown.contains("naparnik login"), "{shown}");
        assert!(shown.contains("invalid_token"), "{shown}");
    }

    #[test]
    fn plain_errors_keep_their_chain() {
        let err = anyhow::anyhow!("inner").context("outer");
        assert_eq!(render(&err), "outer: inner");
    }

    #[test]
    fn context_and_details_use_the_same_display_format() {
        let err = anyhow::anyhow!("first\rsecond\r\nthird\nlast").context("outer\x1b");
        assert_eq!(render(&err), "outer\\x1b: first\\x0dsecond\nthird\nlast");
        let api = ApiError::from_http_body(502, b"first\rsecond\r\nthird");
        assert!(describe_api_error(&api).contains("first\\x0dsecond\nthird"));
    }

    #[test]
    fn engine_errors_get_the_same_hints() {
        let shown = describe_with_hint(ErrorKind::Unauthorized, "401 invalid_token", None);
        assert!(shown.contains("naparnik login"), "{shown}");
        assert!(shown.contains("401 invalid_token"), "{shown}");
        assert_eq!(describe_with_hint(ErrorKind::Other, "boom", None), "boom");
    }

    /// The first errors a new user can meet say what to do next: where the key comes from (401),
    /// the tariff page (402 `no_active_tariff`), wait and retry (429 after the client's own
    /// retries, 5xx).
    #[test]
    fn first_hour_errors_say_what_to_do() {
        let shown =
            |status: u16, body: &[u8]| describe_api_error(&ApiError::from_http_body(status, body));
        let e401 = shown(
            401,
            br#"{"error":"Invalid token","error_type":"invalid_token"}"#,
        );
        assert!(e401.contains("portal.1c.ru"), "{e401}");
        assert!(e401.contains("naparnik login"), "{e401}");
        let tariff = shown(402, br#"{"error":"x","error_type":"no_active_tariff"}"#);
        assert!(tariff.contains("нет активной опции"), "{tariff}");
        assert!(
            tariff.ends_with("Проверьте тариф сервиса 1С:Напарник на code.1c.ai/tokens."),
            "{tariff}"
        );
        let slow = shown(429, br#"{"error":"x","error_type":"rate_limit_exceeded"}"#);
        assert!(slow.contains("HTTP 429"), "{slow}");
        assert!(slow.contains(&text::rate_limited(None)), "{slow}");
        let server = shown(502, b"Bad Gateway");
        assert!(server.contains("HTTP 502"), "{server}");
        assert!(server.contains(common::SERVER_ERROR_HINT), "{server}");
    }

    /// The wait the server asked for (`Retry-After`, 300 s in a live answer) is data on the error:
    /// the advice names it, and the error's own text stays the server's words.
    #[test]
    fn the_wait_the_server_asked_for_is_named_in_the_advice() {
        let e = ApiError::Http {
            status: 429,
            error_type: Some("rate_limit_exceeded".into()),
            message: "Too many requests".into(),
            retry_after: Some(Duration::from_secs(300)),
        };
        let shown = describe_api_error(&e);
        assert!(shown.contains("подождите 5 минут и повторите"), "{shown}");
        assert_eq!(shown.matches("запросы реже").count(), 1, "{shown}");
        assert_eq!(
            e.to_string(),
            "ошибка сервера (HTTP 429, rate_limit_exceeded): Too many requests"
        );
    }

    /// The event paths carry the text alone (the wait is not in the protocol), so an event of a
    /// rate-limited error names no number.
    #[test]
    fn an_event_of_a_rate_limit_names_no_number() {
        let shown = describe_with_hint(ErrorKind::RateLimited, "429 rate_limit_exceeded", None);
        assert_eq!(
            shown,
            format!("429 rate_limit_exceeded. {}", text::rate_limited(None))
        );
        assert!(!shown.contains("минут"), "{shown}");
        assert!(!shown.contains("секунд"), "{shown}");
    }

    #[test]
    fn a_refused_access_says_what_to_check() {
        let e = ApiError::from_http_body(403, br#"{"error":"x","error_type":"access_denied"}"#);
        let shown = describe_api_error(&e);
        assert!(shown.contains("HTTP 403"), "{shown}");
        assert!(shown.contains(common::ACCESS_DENIED_HINT), "{shown}");
    }

    #[test]
    fn budget_and_network_hints() {
        let e = ApiError::from_http_body(402, br#"{"error":"x","error_type":"budget_exceeded"}"#);
        assert!(describe_api_error(&e).contains("naparnik budget"));
        assert!(!describe_api_error(&e).contains(common::NO_TARIFF_HINT));
        let e = ApiError::Network {
            message: "refused".into(),
        };
        assert!(describe_api_error(&e).contains(common::NETWORK_HINT));
    }
}
