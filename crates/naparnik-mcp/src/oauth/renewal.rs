//! Why a stored sign-in could not be used, when that may pass: the network, or a failure of the server that
//! was asked, either for the metadata before the first request or for a new token. `rmcp` reports it in its
//! own words, a refresh even without the cause, so it is noted here, where the request is made
//! ([`super::requests`]). The stored sign-in stays.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use http::StatusCode;
use serde_json::Value;

use crate::secrets::Secrets;
use crate::{model_text, text};

/// Longest answer of the authorization server in a text, in characters.
const MAX_ANSWER_CHARS: usize = 200;

/// What went wrong with a request.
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
}

/// What a request is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Step {
    /// The metadata of the sign-in, from this host: the MCP server or its authorization server.
    Metadata(String),
    /// A new token.
    Refresh,
}

/// A request that failed for now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    step: Step,
    cause: Cause,
}

impl Failure {
    /// What the user is told about the server `server`.
    pub(crate) fn for_screen(&self, server: &str) -> String {
        match &self.step {
            Step::Metadata(host) => {
                let why = match &self.cause {
                    Cause::Unreachable => text::UNREACHABLE,
                    Cause::Silent => text::SILENT,
                    Cause::Answered(answer) => answer,
                    Cause::Unusable => text::UNUSABLE,
                };
                text::not_checked(host, why)
            }
            Step::Refresh => {
                let why = match &self.cause {
                    Cause::Unreachable => text::AUTH_UNREACHABLE.to_owned(),
                    Cause::Silent => text::AUTH_SILENT.to_owned(),
                    Cause::Answered(answer) => format!("{} {answer}", text::AUTH_ANSWERED),
                    Cause::Unusable => text::AUTH_UNUSABLE.to_owned(),
                };
                text::not_renewed(server, &why)
            }
        }
    }

    /// The same for the model.
    pub(crate) fn for_model(&self, server: &str) -> String {
        match &self.step {
            Step::Metadata(host) => {
                let why = match &self.cause {
                    Cause::Unreachable => model_text::UNREACHABLE,
                    Cause::Silent => model_text::SILENT,
                    Cause::Answered(answer) => answer,
                    Cause::Unusable => model_text::UNUSABLE,
                };
                model_text::not_checked(server, host, why)
            }
            Step::Refresh => {
                let why = match &self.cause {
                    Cause::Unreachable => model_text::AUTH_UNREACHABLE.to_owned(),
                    Cause::Silent => model_text::AUTH_SILENT.to_owned(),
                    Cause::Answered(answer) => format!("{} {answer}", model_text::AUTH_ANSWERED),
                    Cause::Unusable => model_text::AUTH_UNUSABLE.to_owned(),
                };
                model_text::not_renewed(server, &why)
            }
        }
    }
}

#[derive(Default)]
struct State {
    /// The requests that wait for an answer.
    under_way: Vec<Step>,
    failure: Option<Failure>,
}

/// The requests one server's stored sign-in needs. The clones share it.
#[derive(Clone, Default)]
pub(crate) struct Renewal(Arc<Mutex<State>>);

/// A request that waits for its answer, until it is dropped.
pub(super) struct UnderWay {
    renewal: Renewal,
    step: Step,
}

impl UnderWay {
    /// It failed, which may pass. Of several requests for the metadata the first failure counts.
    pub(super) fn failed(&self, cause: Cause) {
        let step = self.step.clone();
        let failure = Failure { step, cause };
        self.renewal.state().failure.get_or_insert(failure);
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        let mut state = self.renewal.state();
        if let Some(at) = state.under_way.iter().position(|step| *step == self.step) {
            state.under_way.remove(at);
        }
    }
}

impl Renewal {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets the failure before.
    pub(super) fn forget(&self) {
        self.state().failure = None;
    }

    pub(super) fn begin(&self, step: Step) -> UnderWay {
        let mut state = self.state();
        if step == Step::Refresh {
            state.failure = None;
        }
        state.under_way.push(step.clone());
        drop(state);
        UnderWay {
            renewal: self.clone(),
            step,
        }
    }

    /// The request that is still without an answer, as a failure.
    pub(crate) fn silent(&self) -> Option<Failure> {
        let step = self.state().under_way.last().cloned()?;
        let cause = Cause::Silent;
        Some(Failure { step, cause })
    }

    /// The failure noted since the last refresh or connection began.
    pub(crate) fn failure(&self) -> Option<Failure> {
        self.state().failure.clone()
    }

    /// Of the refresh that has just failed.
    pub(crate) fn failed_refresh(&self) -> Failure {
        self.failure().unwrap_or(Failure {
            step: Step::Refresh,
            cause: Cause::Unusable,
        })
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
            match Cause::answered(status, &body, &secrets) {
                Cause::Answered(answer) => answer,
                other => panic!("{other:?}"),
            }
        };
        let body = serde_json::json!({
            "error": "server_error", "error_description": "no\nfake-refresh \x1b[2J"
        });
        assert_eq!(answered(body), "HTTP 500: server_error: no *** \\x1b[2J");
        assert_eq!(answered(Value::Null), "HTTP 500");
        let long = serde_json::json!({"error": "x".repeat(5000)});
        assert!(answered(long).chars().count() < 300);
    }

    #[test]
    fn a_request_is_under_way_until_it_ends_or_is_dropped() {
        let renewal = Renewal::default();
        let first = renewal.begin(Step::Metadata("example.com".to_owned()));
        drop(renewal.begin(Step::Refresh));
        let silent = renewal.silent().unwrap().for_screen("demo");
        assert!(silent.contains("example.com"), "{silent}");
        drop(first);
        assert_eq!(renewal.silent(), None);
    }

    /// A refresh that ends without a cause of its own does not get the one of a refresh before it.
    #[test]
    fn the_cause_is_of_the_last_refresh() {
        let renewal = Renewal::default();
        renewal.begin(Step::Refresh).failed(Cause::Unreachable);
        let failed = renewal.failed_refresh();
        assert_eq!(failed.cause, Cause::Unreachable);
        drop(renewal.begin(Step::Refresh));
        assert_eq!(renewal.failure(), None);
        assert_eq!(renewal.failed_refresh().cause, Cause::Unusable);
    }
}
