//! Why the token of a server could not be refreshed, when that may pass: the network, or a failure of the
//! authorization server. `rmcp` reports it in its own words and without the cause, so it is noted here,
//! where the request is made ([`super::requests`]). The stored sign-in stays.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use http::StatusCode;
use serde_json::Value;

use crate::secrets::Secrets;
use crate::{model_text, text};

/// Longest answer of the authorization server in a text, in characters.
const MAX_ANSWER_CHARS: usize = 200;

/// Why there is no new token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cause {
    /// No connection, or it broke.
    Unreachable,
    /// No answer in time.
    Silent,
    /// An error of the server: one safe line.
    Answered(String),
    /// An answer without a token, or an address that is not asked.
    Unusable,
}

impl Cause {
    /// The error `body` that came with `status`.
    pub(super) fn answered(status: StatusCode, body: &Value, secrets: &Secrets) -> Self {
        let said = [&body["error"], &body["error_description"]];
        let said = said.into_iter().filter_map(Value::as_str);
        let mut answer = format!("HTTP {}", status.as_u16());
        for part in said.filter(|part| !part.is_empty()) {
            answer.push_str(": ");
            answer.push_str(part);
        }
        Self::Answered(secrets.said(&answer, MAX_ANSWER_CHARS))
    }

    /// Why `error` came in place of an answer.
    pub(super) fn of(error: &(dyn std::error::Error + Send + Sync + 'static)) -> Self {
        match error.downcast_ref::<reqwest::Error>() {
            Some(error) if error.is_timeout() => Self::Silent,
            Some(_) => Self::Unreachable,
            None => Self::Unusable,
        }
    }

    pub(crate) fn for_screen(&self) -> String {
        match self {
            Self::Unreachable => text::AUTH_UNREACHABLE.to_owned(),
            Self::Silent => text::AUTH_SILENT.to_owned(),
            Self::Answered(answer) => format!("{} {answer}", text::AUTH_ANSWERED),
            Self::Unusable => text::AUTH_UNUSABLE.to_owned(),
        }
    }

    pub(crate) fn for_model(&self) -> String {
        match self {
            Self::Unreachable => model_text::AUTH_UNREACHABLE.to_owned(),
            Self::Silent => model_text::AUTH_SILENT.to_owned(),
            Self::Answered(answer) => format!("{} {answer}", model_text::AUTH_ANSWERED),
            Self::Unusable => model_text::AUTH_UNUSABLE.to_owned(),
        }
    }
}

#[derive(Default)]
struct State {
    /// Refreshes that wait for an answer.
    under_way: usize,
    /// Of the last one that failed.
    cause: Option<Cause>,
}

/// The refreshes of one server. The clones share it.
#[derive(Clone, Default)]
pub(crate) struct Renewal(Arc<Mutex<State>>);

/// A refresh that waits for its answer, until it is dropped.
pub(super) struct UnderWay(Renewal);

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.0.state().under_way -= 1;
    }
}

impl Renewal {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn begin(&self) -> UnderWay {
        self.state().under_way += 1;
        UnderWay(self.clone())
    }

    pub(super) fn failed(&self, cause: Cause) {
        self.state().cause = Some(cause);
    }

    pub(crate) fn is_under_way(&self) -> bool {
        self.state().under_way > 0
    }

    /// Of the refresh that has just failed.
    pub(crate) fn cause(&self) -> Cause {
        self.state().cause.clone().unwrap_or(Cause::Unusable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_the_server_is_one_short_line_without_secrets() {
        let secrets = Secrets::default();
        secrets.remember(vec!["fake-refresh".to_owned()]);
        let answered = |body: Value| {
            let status = StatusCode::INTERNAL_SERVER_ERROR;
            Cause::answered(status, &body, &secrets).for_screen()
        };
        let body = serde_json::json!({
            "error": "server_error", "error_description": "no\nfake-refresh \x1b[2J"
        });
        let shown = answered(body);
        assert!(
            shown.ends_with(" HTTP 500: server_error: no *** \\x1b[2J"),
            "{shown}"
        );
        assert!(answered(Value::Null).ends_with(" HTTP 500"));
        let long = serde_json::json!({"error": "x".repeat(5000)});
        assert!(answered(long).chars().count() < 300);
    }

    #[test]
    fn a_refresh_is_under_way_until_it_ends_or_is_dropped() {
        let renewal = Renewal::default();
        let first = renewal.begin();
        drop(renewal.begin());
        assert!(renewal.is_under_way());
        drop(first);
        assert!(!renewal.is_under_way());
    }
}
