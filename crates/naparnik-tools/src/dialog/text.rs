//! Screen texts of `present_plan` and `ask_user` (Russian).

use naparnik_core::config::PermissionMode;

pub(super) const NOT_APPROVED: &str = "план не утверждён";
pub(super) const NO_ANSWER: &str = "без ответа";

pub(super) fn approved(mode: PermissionMode) -> String {
    format!("план утверждён, режим {mode}")
}

pub(super) fn rework(comment: &str) -> String {
    format!("план на доработку: {comment}")
}

pub(super) fn answer(text: &str) -> String {
    format!("ответ: {text}")
}
