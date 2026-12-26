//! Screen texts of `naparnik sessions delete|archive|unarchive` and of the same from the `/resume`
//! list.

pub(super) const SESSION_ID_AMBIGUOUS: &str =
    "под это начало идентификатора подходит несколько сессий:";
pub(super) const SESSION_WORD: &str = "Сессия";
pub(super) const SESSION_PROJECT: &str = "проект:";
pub(super) const SESSION_DELETE_ASK: &str =
    "Удалить её вместе с диалогом на сервере? Файлы сессии:";
pub(super) const SESSION_DELETE_ANSWERS: &str = "[y] да, [n] нет:";
pub(super) const SESSION_DELETE_NO_TERMINAL: &str =
    "без терминала спросить подтверждение нельзя: добавьте --yes";
pub(super) const SESSION_DELETE_CANCELLED: &str = "Отменено, ничего не удалено.";
pub(super) const SESSION_DELETED: &str = "Удалена сессия";
pub(super) const SESSION_SHARED_KEPT: &str = "Диалог на сервере общий с другой сессией (/fork) и \
     оставлен, удалены только локальные файлы. Общих диалогов:";
pub(super) const SESSION_DELETE_SERVER: &str = "сервер не удалил диалог, сессия оставлена";
pub(super) const SESSION_DELETE_FILES: &str = "не удалось удалить файлы сессии";
pub(super) const SESSION_DELETE_UNCHECKED: &str =
    "не удалось проверить другие сессии, ничего не удалено";
pub(super) const SESSION_RECHECK_FAILED: &str =
    "не удалось повторно проверить другие сессии, файлы сессии сохранены";
pub(super) const SESSION_DELETE_BUSY: &str = "Сейчас Напарник удаляет другую сессию.";
pub(super) const SESSION_DELETE_AGAIN: &str = "Повторите удаление позже.";
pub(super) const SESSION_ID_MISMATCH: &str = "идентификатор в заголовке журнала не совпадает с именем \
     файла (копия другой сессии?), удалить или убрать в архив его нельзя. Файл:";
pub(super) const SESSION_DIALOG_MISSING: &str =
    "диалог не найден на сервере: уже удалён или принадлежит другому ключу";
pub(super) const SESSION_DELETE_FILES_ANYWAY: &str =
    "Всё равно удалить локальные файлы сессии? [y] да, [n] нет:";
pub(super) const SESSION_FILES_KEPT: &str = "Локальные файлы сессии оставлены.";
pub(super) const SESSION_DELETE_BY_COMMAND: &str =
    "Сессия оставлена. Удалить локальные файлы: naparnik sessions delete";
pub(super) const SESSION_DIALOGS_DELETED: &str = "На сервере уже удалено диалогов:";
pub(super) const SESSION_COPIES_GONE: &str = "Копии файлов для /rewind уже удалены.";
pub(super) const SESSION_COPIES_PARTLY: &str = "Копии файлов для /rewind могли удалиться частично.";
pub(super) const SESSION_HISTORY_STAYS: &str = "Отправленные сообщения остаются в истории ввода проекта \
     (↑, Ctrl+R). Стереть всю историю проекта - удалить файл:";
pub(super) const SESSION_DELETE_OTHER_SERVER: &str =
    "сессия записана для другого сервера, удалить её можно с ключом --base-url";
pub(super) const SESSION_ARCHIVED: &str = "В архиве сессия";
pub(super) const SESSION_ARCHIVE_BACK: &str = "Вернуть: naparnik sessions unarchive";
pub(super) const SESSION_UNARCHIVED: &str = "Возвращена из архива сессия";
pub(super) const SESSION_NOT_ARCHIVED: &str = "Эта сессия не в архиве:";
pub(super) const SIZE_BYTES: &str = "Б";
pub(super) const SIZE_KIB: &str = "КБ";
pub(super) const SIZE_MIB: &str = "МБ";
