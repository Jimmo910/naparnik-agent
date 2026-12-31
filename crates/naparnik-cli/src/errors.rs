//! Exit codes and turning errors into messages for the user.

use naparnik_api::{ApiError, ErrorKind, text as api_text};
use naparnik_core::config::SystemEnv;
use naparnik_core::display::sanitize;
use naparnik_core::protocol::Event;

use crate::{proxy, text};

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

/// An API error with what to do about it.
pub fn describe_api_error(e: &ApiError) -> String {
    display_message(&describe_error(e.kind(), &e.to_string()))
}

pub fn describe_api_error_at(e: &ApiError, server: &str) -> String {
    let hint = proxy::advice(&SystemEnv, Some(server));
    display_message(&describe_with_hint(e.kind(), &e.to_string(), Some(&hint)))
}

/// An error of `kind` with the text `e` and what to do about it (also for the engine's
/// `Event::Error`, which carries the kind and the text).
pub fn describe_error(kind: ErrorKind, e: &str) -> String {
    describe_with_hint(kind, e, None)
}

pub fn describe_with_hint(kind: ErrorKind, e: &str, hint: Option<&str>) -> String {
    match kind {
        ErrorKind::Unauthorized => format!("{} ({e}). {}", text::KEY_REJECTED, text::LOGIN_HINT),
        ErrorKind::BudgetExceeded => format!("{e}. {}", text::BUDGET_EXCEEDED_HINT),
        ErrorKind::NoActiveTariff => format!("{} ({e}). {}", text::NO_TARIFF, text::NO_TARIFF_HINT),
        ErrorKind::AccessDenied => format!("{e}. {}", text::ACCESS_DENIED_HINT),
        // An HTTP 429 already names the wait the server asked for (see
        // `naparnik_api::text::rate_limited`); an error of another origin gets the advice
        // without a number.
        ErrorKind::RateLimited if e.contains(api_text::RATE_LIMITED) => e.to_owned(),
        ErrorKind::RateLimited => format!("{e}. {}", api_text::rate_limited(None)),
        ErrorKind::Server => format!("{e}. {}", text::SERVER_ERROR_HINT),
        ErrorKind::NotFound => format!("{} ({e})", text::NOT_FOUND_HINT),
        ErrorKind::Conflict => format!("{} ({e})", text::CONFLICT_HINT),
        ErrorKind::Network | ErrorKind::Timeout => {
            let proxy = hint.map_or_else(|| proxy::advice(&SystemEnv, None), str::to_owned);
            format!("{e}. {}. {proxy}", text::NETWORK_HINT)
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
        let shown = describe_error(ErrorKind::Unauthorized, "401 invalid_token");
        assert!(shown.contains("naparnik login"), "{shown}");
        assert!(shown.contains("401 invalid_token"), "{shown}");
        assert_eq!(describe_error(ErrorKind::Other, "boom"), "boom");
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
        assert!(slow.contains(&api_text::rate_limited(None)), "{slow}");
        let server = shown(502, b"Bad Gateway");
        assert!(server.contains("HTTP 502"), "{server}");
        assert!(server.contains(text::SERVER_ERROR_HINT), "{server}");
    }

    /// The wait the server asked for (`Retry-After`, 300 s in a live answer) is shown in words,
    /// and the advice appears once: it comes with the error text, not as a second hint.
    #[test]
    fn the_wait_the_server_asked_for_is_shown_once() {
        let advice = api_text::rate_limited(Some(Duration::from_secs(300)));
        let e = ApiError::Http {
            status: 429,
            error_type: Some("rate_limit_exceeded".into()),
            message: format!("Too many requests. {advice}"),
        };
        let shown = describe_api_error(&e);
        assert!(shown.contains("подождите 5 минут и повторите"), "{shown}");
        assert_eq!(shown.matches(api_text::RATE_LIMITED).count(), 1, "{shown}");
    }

    #[test]
    fn a_refused_access_says_what_to_check() {
        let e = ApiError::from_http_body(403, br#"{"error":"x","error_type":"access_denied"}"#);
        let shown = describe_api_error(&e);
        assert!(shown.contains("HTTP 403"), "{shown}");
        assert!(shown.contains(text::ACCESS_DENIED_HINT), "{shown}");
    }

    #[test]
    fn budget_and_network_hints() {
        let e = ApiError::from_http_body(402, br#"{"error":"x","error_type":"budget_exceeded"}"#);
        assert!(describe_api_error(&e).contains("naparnik budget"));
        assert!(!describe_api_error(&e).contains(text::NO_TARIFF_HINT));
        let e = ApiError::Network {
            message: "refused".into(),
        };
        assert!(describe_api_error(&e).contains(text::NETWORK_HINT));
    }
}
