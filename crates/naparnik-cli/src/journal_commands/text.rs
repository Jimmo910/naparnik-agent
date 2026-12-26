//! Messages about forks and conversations kept on the server.

pub(super) const WRITE_FAILED: &str = "Команда недоступна из-за ошибки записи в журнал. \
    Чтобы открыть сохранённую часть диалога, закройте сеанс и выполните naparnik resume ИД. \
    Сообщений после сбоя в ней не будет.";

pub(super) const FORK_NOTHING: &str = "ветвить нечего: в этой сессии ещё нет диалога с сервером";
pub(super) const FORK_FAILED: &str = "не удалось создать ветку сессии";
pub(super) const FORK_MISSING: &str = "Не удалось сохранить копии для /rewind";
pub(super) const FORK_BACKUPS_UNAVAILABLE: &str = "Не удалось открыть каталог копий для /rewind.";

pub(super) fn forked(new: &str, old: &str) -> String {
    format!("Новая ветка разговора: сессия {new}. Прежняя остаётся: naparnik resume {old}.")
}

pub(super) const EXEC_KEPT_SHARED: &str = "Диалог общий с другой сессией и оставлен на сервере:";
pub(super) const EXEC_KEPT_UNCHECKED: &str =
    "Не удалось проверить другие сессии. Диалог остался на сервере:";
