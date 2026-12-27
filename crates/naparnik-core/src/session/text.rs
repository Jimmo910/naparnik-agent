//! What the user reads about `/rename`, `/fork`, `/export`, `/copy` and past messages (Russian).

use crate::display::sanitize;

pub(super) fn attachment_label(name: &str, size: u64) -> String {
    format!("[{name} · {size} Б] ")
}

pub(crate) const CMD_RENAME_ARGS: &str = "<название>";
pub(crate) const CMD_RENAME: &str = "назвать сессию";
pub(crate) const RENAME_USAGE: &str = "Укажите: /rename <название>";
pub(crate) const CMD_FORK: &str = "продолжить разговор в новой сессии, прежняя остаётся";
pub(crate) const CMD_EXPORT_ARGS: &str = "[файл]";
pub(crate) const CMD_EXPORT: &str = "сохранить разговор в Markdown";
pub(crate) const CMD_COPY_ARGS: &str = "[код]";
pub(crate) const CMD_COPY: &str = "скопировать последний ответ (код - последний блок кода)";
/// The argument of `/copy` for the last code block (`code` works too).
pub(crate) const COPY_CODE_WORD: &str = "код";
pub(crate) const COPY_USAGE: &str = "Укажите: /copy или /copy код";

/// Headings of `/export` ([`super::markdown`]).
pub(crate) const EXPORT_TITLE: &str = "Разговор с Напарником";
pub(crate) const EXPORT_SESSION: &str = "Сессия";
pub(crate) const EXPORT_NEW: &str = "Начат новый диалог.";
pub(crate) const EXPORT_USER: &str = "Вы";
pub(crate) const EXPORT_ASSISTANT: &str = "Напарник";
pub(crate) const EXPORT_CUT_ANSWER: &str = "Напарник (ответ прерван)";
/// Of an answer taken from the saved conversation after a cut.
pub(crate) const EXPORT_PERHAPS_CUT: &str = "Напарник (ответ может быть неполным)";

/// Behind the last answer in the recap ([`super::AnswerEnd::note`]).
pub(crate) const RECAP_CUT: &str = " (прервано)";
pub(crate) const RECAP_PERHAPS_CUT: &str = " (может быть неполным)";

/// A file attached to a message, where past messages are shown. `address`: its path, or an address
/// of the editor.
pub(crate) fn attachment(address: &str) -> String {
    let name = address.rsplit(['/', '\\']).next();
    let name = name.filter(|name| !name.is_empty()).unwrap_or(address);
    format!("[вложение {name}]")
}

/// The preview line of a `RenameChat` refused after `/rename`.
pub(crate) const TITLE_KEPT: &str = "сессию назвали вы: название не меняется";
pub(crate) const RENAME_STOPPED: &str = "запрос прерван";

pub(crate) fn renamed(title: &str) -> String {
    format!("Название сессии: {}", sanitize(title))
}

pub(crate) fn rename_failed(why: &str) -> String {
    format!("название на сервере не изменено: {why}")
}

/// The note under `/sessions` in `/help`.
pub(crate) const CMD_SESSIONS_NOTE: &str =
    "удалить или в архив: naparnik sessions delete|archive ИД";
