//! Why a tool call is refused or closed without running, rendered twice: in English for the
//! model (the tool result, [`crate::model_text`]) and in Russian for the screen (the dialog, the
//! notice, the call's preview line, [`crate::text`]).

use std::fmt;
use std::path::PathBuf;

use crate::onec::support::{self, LockedObject};
use crate::protocol::Decision;
use crate::{model_text, text};

/// Why the permission policy refuses a call without asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    /// A file with secrets or the program's key (the path as given).
    SecretFile(PathBuf),
    /// A `deny` rule (its text).
    Rule(String),
    /// Plan mode: an MCP tool without an explicit `allow` rule.
    PlanMcp,
    /// Plan mode: anything but reading.
    PlanReadOnly,
    /// Plan mode: a path outside the project.
    Outside(PathBuf),
    /// An edit of objects locked by vendor support ([`crate::onec::support`]).
    VendorLock(Vec<LockedObject>),
    /// A call that could change files in a `/review` turn.
    ReviewReadOnly,
}

/// The words of one audience.
struct Words {
    secret_file: &'static str,
    denied_by_rule: &'static str,
    plan_mcp: &'static str,
    plan_read_only: &'static str,
    outside: &'static str,
    vendor_lock: fn(&[LockedObject]) -> String,
    review_read_only: &'static str,
}

const MODEL: Words = Words {
    secret_file: model_text::SECRET_FILE,
    denied_by_rule: model_text::DENIED_BY_RULE,
    plan_mcp: model_text::PLAN_MCP_NOT_ALLOWED,
    plan_read_only: model_text::PLAN_READ_ONLY,
    outside: model_text::OUTSIDE_PROJECT,
    vendor_lock: model_text::vendor_lock,
    review_read_only: model_text::REVIEW_READ_ONLY,
};

const SCREEN: Words = Words {
    secret_file: text::SECRET_FILE,
    denied_by_rule: text::DENIED_BY_RULE,
    plan_mcp: text::PLAN_MCP_NOT_ALLOWED,
    plan_read_only: text::PLAN_READ_ONLY,
    outside: text::OUTSIDE_PROJECT,
    vendor_lock: support::text::vendor_lock_refused,
    review_read_only: text::REVIEW_READ_ONLY,
};

impl DenyReason {
    /// The reason in the tool result (English).
    pub fn model(&self) -> String {
        self.render(&MODEL)
    }

    /// The reason on the screen (Russian); also the [`fmt::Display`] form.
    pub fn screen(&self) -> String {
        self.render(&SCREEN)
    }

    /// `(model, screen)`.
    pub(crate) fn texts(&self) -> (String, String) {
        (self.model(), self.screen())
    }

    fn render(&self, words: &Words) -> String {
        match self {
            Self::SecretFile(path) => format!("{}: {}", words.secret_file, path.display()),
            Self::Rule(rule) => format!("{} {rule}", words.denied_by_rule),
            Self::PlanMcp => words.plan_mcp.to_owned(),
            Self::PlanReadOnly => words.plan_read_only.to_owned(),
            Self::Outside(path) => format!("{}: {}", words.outside, path.display()),
            Self::VendorLock(objects) => (words.vendor_lock)(objects),
            Self::ReviewReadOnly => words.review_read_only.to_owned(),
        }
    }
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.screen())
    }
}

/// A fixed comment of a call that was refused or closed by the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Note {
    /// The user interrupted the turn.
    Interrupted,
    /// The turn ended before execution or sending an approval.
    NotStarted,
    /// The user left the question about a plan without approving it.
    PlanLeft,
    /// `exec`: the mode would ask, and nobody can answer.
    NonInteractive,
    /// The user said no without a comment.
    UserDenied,
    /// The pending calls of an earlier turn, closed before a new message.
    NewInput,
    /// The round limit was reached and the user did not go on.
    RoundLimit,
    /// The in-a-row limit of server tools was reached and the user did not go on.
    ServerLimit,
    /// `exec`: a command asked to run without the sandbox, and nobody can confirm it.
    UnsandboxedNonInteractive,
    /// A call in a turn without tools ([`crate::protocol::Op::Conclude`]).
    Finishing,
}

impl Note {
    pub(crate) fn model(self) -> &'static str {
        match self {
            Self::Interrupted => model_text::INTERRUPTED,
            Self::NotStarted => model_text::NOT_STARTED,
            Self::PlanLeft => model_text::PLAN_LEFT,
            Self::NonInteractive => model_text::NON_INTERACTIVE,
            Self::UserDenied => model_text::USER_DENIED,
            Self::NewInput => model_text::CLOSED_BEFORE_INPUT,
            Self::RoundLimit => model_text::ROUND_LIMIT_STOP,
            Self::ServerLimit => model_text::SERVER_LIMIT_STOP,
            Self::UnsandboxedNonInteractive => model_text::UNSANDBOXED_NON_INTERACTIVE,
            Self::Finishing => model_text::AGENT_FINISHING,
        }
    }

    pub(crate) fn screen(self) -> &'static str {
        match self {
            Self::Interrupted => text::INTERRUPTED,
            Self::NotStarted => text::NOT_STARTED,
            Self::PlanLeft => crate::user_question::text::PLAN_LEFT,
            Self::NonInteractive => text::NON_INTERACTIVE,
            Self::UserDenied => text::USER_DENIED,
            Self::NewInput => text::CLOSED_BEFORE_INPUT,
            Self::RoundLimit => text::ROUND_LIMIT_STOP,
            Self::ServerLimit => text::SERVER_LIMIT_STOP,
            Self::UnsandboxedNonInteractive => text::UNSANDBOXED_NON_INTERACTIVE,
            Self::Finishing => text::AGENT_FINISHING,
        }
    }

    /// `(model, screen)`.
    pub(crate) fn texts(self) -> (String, String) {
        (self.model().to_owned(), self.screen().to_owned())
    }

    /// The answer to a tool's question that the user did not or could not give.
    pub(crate) fn decision(self) -> Decision {
        Decision::Deny {
            comment: Some(self.model().to_owned()),
        }
    }

    /// The user's own comment of a refusal goes to both as it is; without one, [`Self::UserDenied`].
    pub(crate) fn user_comment(comment: Option<String>) -> (String, String) {
        match comment.filter(|c| !c.trim().is_empty()) {
            Some(comment) => (comment.clone(), comment),
            None => Self::UserDenied.texts(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_cyrillic(s: &str) -> bool {
        s.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c))
    }

    #[test]
    fn every_reason_is_english_for_the_model_and_russian_on_the_screen() {
        let reasons = [
            DenyReason::SecretFile(PathBuf::from(".env")),
            DenyReason::Rule("run_command(rm *)".into()),
            DenyReason::PlanMcp,
            DenyReason::PlanReadOnly,
            DenyReason::Outside(PathBuf::from("/etc/hosts")),
            DenyReason::ReviewReadOnly,
            DenyReason::VendorLock(Vec::new()),
        ];
        for reason in reasons {
            let (model, screen) = reason.texts();
            assert!(!has_cyrillic(&model), "{model}");
            assert!(has_cyrillic(&screen), "{screen}");
            assert_eq!(reason.to_string(), screen);
        }
        assert_eq!(
            DenyReason::Rule("run_command(rm *)".into()).model(),
            "denied by the rule run_command(rm *)"
        );
        assert_eq!(
            DenyReason::SecretFile(PathBuf::from(".env")).model(),
            "access to files with secrets and to the program's key is denied: .env"
        );
        for note in [
            Note::Interrupted,
            Note::NotStarted,
            Note::PlanLeft,
            Note::NonInteractive,
            Note::UserDenied,
            Note::NewInput,
            Note::RoundLimit,
            Note::ServerLimit,
            Note::UnsandboxedNonInteractive,
        ] {
            assert!(!has_cyrillic(note.model()), "{note:?}");
            assert!(has_cyrillic(note.screen()), "{note:?}");
        }
        assert_eq!(
            Note::user_comment(Some("не трогай".into())),
            ("не трогай".to_owned(), "не трогай".to_owned())
        );
        assert_eq!(
            Note::user_comment(Some(" ".into())),
            Note::UserDenied.texts()
        );
    }
}
