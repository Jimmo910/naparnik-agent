//! Why a stored sign-in could not be used, when that may pass: the network, or a failure of the server that
//! was asked, either for the metadata before the first request or for a new token. `rmcp` reports it in its
//! own words, a refresh even without the cause, so it is noted here, where the request is made
//! ([`super::requests`]). Several requests may need a new token at the same time, one after the other: what
//! `rmcp` says about a refresh that failed has a mark in it by which its own cause is found. The stored
//! sign-in stays.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use http::StatusCode;
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::timeout;

use crate::secrets::Secrets;
use crate::{model_text, text};

/// Longest answer of the authorization server in a text, in characters.
const MAX_ANSWER_CHARS: usize = 200;
/// The mark of a refresh that failed is this and its number.
const MARK: &str = "naparnik-refresh-";
/// So many of the last failures are kept until somebody asks for them.
const MAX_KEPT: usize = 32;
/// How long the end of the program waits for the renewals.
const END_LIMIT: Duration = Duration::from_secs(3);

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
    /// Why the metadata did not come for the last connection.
    no_metadata: Option<Failure>,
    /// How many refreshes have failed so far.
    failed: u64,
    /// The last of them: their numbers and causes.
    causes: VecDeque<(u64, Cause)>,
}

/// How many tasks of the program may still store a new token, whatever server it is for. The clones share it.
#[derive(Debug, Clone, Default)]
pub struct Renewals(watch::Sender<usize>);

impl Renewals {
    fn begin(&self) -> Running {
        self.0.send_modify(|running| *running += 1);
        Running(self.0.clone())
    }

    /// Waits for these tasks, at most [`END_LIMIT`]. For the end of the program, which cuts them off: a refresh
    /// token the server has replaced meanwhile is of no use to the next start. Nothing else has to wait, since
    /// they need neither the request that began them nor its server.
    pub async fn ended(&self) {
        let mut running = self.0.subscribe();
        let none = running.wait_for(|running| *running == 0);
        let _ = timeout(END_LIMIT, none).await;
    }
}

/// The requests one server's stored sign-in needs. The clones share it.
#[derive(Clone, Default)]
pub(crate) struct Renewal {
    state: Arc<Mutex<State>>,
    running: Renewals,
}

/// A task that may store a new token, until it is dropped.
pub(super) struct Running(watch::Sender<usize>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.send_modify(|running| *running -= 1);
    }
}

/// A request that waits for its answer, until it is dropped.
pub(super) struct UnderWay {
    renewal: Renewal,
    step: Step,
}

impl UnderWay {
    /// The metadata did not come, which may pass. Of several requests the first failure counts.
    pub(super) fn no_metadata(&self, cause: Cause) {
        let step = self.step.clone();
        let failure = Failure { step, cause };
        self.renewal.state().no_metadata.get_or_insert(failure);
    }

    /// The refresh failed, which may pass; its mark.
    pub(super) fn no_token(&self, cause: Cause) -> String {
        let mut state = self.renewal.state();
        state.failed += 1;
        let number = state.failed;
        state.causes.push_back((number, cause));
        if state.causes.len() > MAX_KEPT {
            state.causes.pop_front();
        }
        format!("{MARK}{number}")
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
    /// Its tasks count among `running`.
    pub(crate) fn among(running: Renewals) -> Self {
        Self {
            running,
            ..Self::default()
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A task that may store a new token begins.
    pub(super) fn run(&self) -> Running {
        self.running.begin()
    }

    /// A new connection begins: the metadata are asked for again.
    pub(super) fn forget(&self) {
        self.state().no_metadata = None;
    }

    pub(super) fn begin(&self, step: Step) -> UnderWay {
        self.state().under_way.push(step.clone());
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

    /// Why the metadata did not come for the last connection, if that may pass.
    pub(crate) fn no_metadata(&self) -> Option<Failure> {
        self.state().no_metadata.clone()
    }

    /// The refresh of which `rmcp` has `said` that it failed. Without a mark `rmcp` could not read the
    /// answer.
    pub(crate) fn failed_refresh(&self, said: &str) -> Failure {
        let number = said.rsplit_once(MARK).and_then(|(_, n)| n.parse().ok());
        let state = self.state();
        let mut causes = state.causes.iter();
        let own = causes.find(|(kept, _)| Some(*kept) == number);
        Failure {
            step: Step::Refresh,
            cause: own.map_or(Cause::Unusable, |(_, cause)| cause.clone()),
        }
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

    /// The end of the program waits for every renewal of every server, but not for one that hangs.
    #[tokio::test(start_paused = true)]
    async fn the_end_waits_for_a_renewal_for_a_while() {
        let renewals = Renewals::default();
        let begun = tokio::time::Instant::now();
        renewals.ended().await;
        assert_eq!(begun.elapsed(), Duration::ZERO);

        let [renewal, other] = [(); 2].map(|()| Renewal::among(renewals.clone()));
        let (one, two) = (renewal.run(), other.run());
        let tasks = async {
            drop(one);
            tokio::time::sleep(END_LIMIT / 2).await;
            drop(two);
        };
        tokio::join!(renewals.ended(), tasks);
        assert_eq!(begun.elapsed(), END_LIMIT / 2);

        let _hangs = renewal.run();
        let begun = tokio::time::Instant::now();
        renewals.ended().await;
        assert!(begun.elapsed() >= END_LIMIT && begun.elapsed() < END_LIMIT * 2);
    }

    /// Whoever asks late, when other refreshes have begun, failed or gone well meanwhile, gets the cause of
    /// the own one; a failure without a mark gets none of another.
    #[test]
    fn each_failed_refresh_has_its_own_cause() {
        let renewal = Renewal::default();
        let fail = |cause: Cause| {
            let mark = renewal.begin(Step::Refresh).no_token(cause);
            format!("Server returned error response: {mark}")
        };
        let first = fail(Cause::Unreachable);
        let second = fail(Cause::Silent);
        drop(renewal.begin(Step::Refresh));
        renewal.forget();
        assert_eq!(renewal.failed_refresh(&first).cause, Cause::Unreachable);
        assert_eq!(renewal.failed_refresh(&second).cause, Cause::Silent);
        let unread = renewal.failed_refresh("Failed to parse server response");
        assert_eq!(unread.cause, Cause::Unusable);

        for _ in 0..MAX_KEPT {
            fail(Cause::Silent);
        }
        assert_eq!(renewal.state().causes.len(), MAX_KEPT);
        assert_eq!(renewal.failed_refresh(&first).cause, Cause::Unusable);
    }
}
