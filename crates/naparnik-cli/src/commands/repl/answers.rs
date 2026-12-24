//! What is read from the typed lines: continuation and the answers to the yes/no questions.

use naparnik_core::protocol::Decision;

use super::{Answer, parse_approval};
use crate::text;

/// The prompt of the next line after `typed`.
pub(super) fn prompt_after(typed: &str) -> &'static str {
    if typed.is_empty() {
        text::REPL_PROMPT
    } else {
        text::REPL_CONTINUATION
    }
}

/// Adds `line` to `acc`; `true` if it ends with `\` and the input goes on on the next line.
pub fn continue_line(acc: &mut String, line: &str) -> bool {
    match line.strip_suffix('\\') {
        Some(head) => {
            acc.push_str(head);
            acc.push('\n');
            true
        }
        None => {
            acc.push_str(line);
            false
        }
    }
}

/// The answer to the server-tool limit question ([`naparnik_core::protocol::ApprovalKind::ServerToolLimit`]): `y`
/// continues (the engine starts the count again), `n` stops the turn; `a` is not offered and,
/// like anything else, is asked again (`None`).
pub fn limit_decision(answer: &str) -> Option<Decision> {
    match parse_approval(answer)? {
        Answer::Yes => Some(Decision::Allow),
        Answer::No => Some(Decision::Deny { comment: None }),
        Answer::Always => None,
    }
}

/// `y`/`n` (and the words) for the trust question.
pub fn parse_yes_no(answer: &str) -> Option<bool> {
    match parse_approval(answer)? {
        Answer::Yes => Some(true),
        Answer::No => Some(false),
        Answer::Always => None,
    }
}

/// A single letter of the Russian layout as the Latin letter of its key (`н` -> `y`, `т` -> `n`;
/// the table of [`naparnik_tui::input::latin_of_russian_key`]); any other answer as it is.
pub(super) fn by_key(answer: String) -> String {
    let mut chars = answer.chars();
    match (
        chars
            .next()
            .and_then(naparnik_tui::input::latin_of_russian_key),
        chars.next(),
    ) {
        (Some(latin), None) => latin.to_string(),
        _ => answer,
    }
}
