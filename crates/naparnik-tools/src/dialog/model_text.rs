//! Model-facing strings of `present_plan` and `ask_user` (English).

use naparnik_core::config::PermissionMode;
use naparnik_core::permissions::Confirmations;
use naparnik_core::preamble::mode_description;

pub(super) const PRESENT_PLAN: &str = "Plan mode only: show the user your finished plan (Markdown). \
     The user approves it here, and you carry it out in the same turn, or says what to change. Do \
     not ask for approval in text.";
pub(super) const NOT_IN_PLAN_MODE: &str = "The session is not in plan mode: there is nothing to approve. \
     Go on with the task.";
pub(super) const EMPTY_PLAN: &str = "`plan` must be a non-empty text";
pub(super) const NOT_APPROVED: &str = "The user did not approve the plan. The mode is still plan: \
     change nothing, end the turn and wait for the user.";

pub(super) fn plan_too_long(limit: usize) -> String {
    format!("The plan was not shown: it is longer than {limit} characters. Shorten it.")
}

pub(super) fn approved(mode: PermissionMode) -> String {
    format!(
        "The user approved the plan. The permission mode is now {mode}: {}. Carry the plan out now.",
        mode_description(mode, Confirmations::Normal)
    )
}

pub(super) fn rework(comment: &str) -> String {
    format!(
        "The user did not approve the plan yet and wants it changed: {comment}\nThe mode is still \
         plan. Rework the plan and call present_plan again."
    )
}

pub(super) const ASK_USER: &str = "Ask the user one question with 2-4 answers to choose from (the \
     user can also type another one). Only when the choice is the user's and changes what you do; \
     never to ask for permission.";
pub(super) const EMPTY_QUESTION: &str = "`question` must be a non-empty text";
pub(super) const OPTION_COUNT: &str = "`options` must be an array of 2 to 4 objects";
pub(super) const OPTION_LABELS: &str = "every option needs a `label` of its own";
pub(super) const NO_ANSWER: &str = "The user gave no answer. Do not ask the same again: go on with \
     what you know, and say what you assumed.";

pub(super) fn answer(text: &str) -> String {
    format!("The user answered: {text}")
}
