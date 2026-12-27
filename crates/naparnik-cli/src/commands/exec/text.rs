//! Messages specific to `naparnik exec`.

pub(super) fn selected(relative: bool, name: &str, bytes: u64) -> String {
    let source = if relative {
        "Каталог запуска"
    } else {
        "Абсолютный путь"
    };
    format!("{source} · {name} · {bytes} Б")
}

pub(super) const EXEC_STDIN_NOT_UTF8: &str = "текст задачи из stdin не в UTF-8; передайте его в UTF-8 (в PowerShell: $OutputEncoding = [Text.Encoding]::UTF8)";
pub(super) const EXEC_EMPTY_PROMPT: &str = "пустой текст задачи";

pub(super) const EXEC_RESUMED_PLAN: &str =
    "Сессия продолжается в режиме plan. Для выхода укажите --mode ask при следующем запуске.";
pub(super) const EXEC_RESUME_FAILED: &str = "не удалось продолжить сессию";
pub(super) const EXEC_CONVERSATION_DELETED: &str = "диалог удалён на сервере";
pub(super) const EXEC_KEPT: &str = "Диалог сохранён:";
pub(super) const EXEC_NO_CONVERSATION_ID: &str =
    "Сервер не прислал идентификатор диалога. Диалог мог остаться на сервере.";
pub(super) const EXEC_DELETE_SKIPPED: &str = "Напарник не отправил запрос на удаление диалога.";
