//! What the user reads about `/rewind` (Russian).

pub(crate) const REWIND_BOTH: &str = "Вернуть файлы и разговор";
pub(crate) const REWIND_CONVERSATION: &str = "Вернуть только разговор";
pub(crate) const REWIND_FILES: &str = "Вернуть только файлы";
pub(crate) const REWIND_WILL_CHANGE: &str = "Файлы, которые вернутся:";
pub(crate) const REWIND_NOT_COVERED: &str =
    "Не вернутся, прежнее содержимое не сохранено (большой файл или кончилось место для копий):";
pub(crate) const REWIND_COMMANDS: &str = "Изменения, сделанные командами, не возвращаются.";
pub(crate) const REWIND_CONFLICTS: &str = "В этих файлах могут быть ваши правки. Файлы также могла \
    изменить другая программа или команда, которую запустил Напарник.";
pub(crate) const REWIND_OUTSIDE: &str = "Эти файлы находятся за пределами текущего проекта.";
pub(crate) const REWIND_BUSY: &str = "вернуться к прежнему сообщению можно только после хода";
pub(crate) const REWIND_LINK: &str = "путь теперь ведёт через ссылку";
pub(crate) const REWIND_SECRET: &str = "файл с секретами";
pub(crate) const REWIND_CHANGED: &str = "файл снова изменился";
pub(crate) const REWIND_UNVERIFIED: &str = "не удалось проверить содержимое файла";
pub(crate) const REWIND_NO_COPY: &str = "нет сохранённой копии";

pub(crate) fn rewind_more(count: usize) -> String {
    format!("и ещё {count}")
}

pub(crate) fn rewind_file_failed(path: &std::path::Path, why: &str) -> String {
    format!("файл {} не возвращён: {why}", path.display())
}

/// The end of a rewind: `files` put back, `conversation` gone back.
pub(crate) fn rewound(files: usize, conversation: bool) -> String {
    let files = format!("Возвращено файлов: {files}.");
    if conversation {
        format!("Разговор вернулся к выбранному месту. {files}")
    } else {
        files
    }
}
