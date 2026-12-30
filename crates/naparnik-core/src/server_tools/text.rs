/// Why a server tool from the auto-accept list is asked about: the in-a-row limit.
pub(crate) fn server_limit(max: u32) -> String {
    format!(
        "серверные инструменты вызваны без вопроса {max} раз подряд - это предел. \
         Продолжить (счёт начнётся заново) или остановить ход?"
    )
}
pub(crate) const SERVER_LIMIT_STOP: &str = "Ход остановлен: достигнут предел серверных инструментов \
     подряд без подтверждения, пользователь не разрешил продолжать";

// Server tools (`server_tools.rs`): display names and result summaries.
pub(crate) const SERVER_SYNTAX_CHECK: &str = "Проверка синтаксиса 1С";
pub(crate) const SERVER_ITS_SEARCH: &str = "Поиск по ИТС";
pub(crate) const SERVER_ITS_FETCH: &str = "Документ ИТС";
pub(crate) const SERVER_WEB_FETCH: &str = "Загрузка веб-страницы";
pub(crate) const SERVER_RENAME_CHAT: &str = "Переименование диалога";
/// The text of a `RenameChat` result before the title (server format).
pub(crate) const SERVER_RENAMED_PREFIX: &str = "Диалог переименован";
/// The start of a snippet header in an ITS search result (server format).
pub(crate) const ITS_SNIPPET_HEADER: &str = "# Сниппет";
/// Before the document name in an ITS result (server format).
pub(crate) const ITS_DOCUMENT_PLACE: &str = "Расположение документа '";

/// "N строк" with the Russian plural.
pub(crate) fn server_code_lines(n: usize) -> String {
    let word = match (n % 10, n % 100) {
        (_, 11..=14) => "строк",
        (1, _) => "строка",
        (2..=4, _) => "строки",
        _ => "строк",
    };
    format!("{n} {word}")
}

/// A syntax check without errors; `others`: warnings and hints.
pub(crate) fn server_no_errors(others: usize) -> String {
    if others == 0 {
        "ошибок нет".to_owned()
    } else {
        format!("ошибок нет, предупреждений: {others}")
    }
}

/// A syntax check with errors: their count and the first one (`line` 1-based).
pub(crate) fn server_errors(count: usize, line: Option<u64>, message: &str) -> String {
    match line {
        Some(line) => format!("ошибок: {count}, первая: строка {line}: {message}"),
        None => format!("ошибок: {count}, первая: {message}"),
    }
}

/// An ITS search: the number of results and the first titles.
pub(crate) fn server_found(count: u64, titles: &[String]) -> String {
    if titles.is_empty() {
        format!("найдено: {count}")
    } else {
        format!("найдено: {count} - {}", titles.join("; "))
    }
}

/// A fetched web page: its size and first line.
pub(crate) fn server_page(chars: usize, first: &str) -> String {
    format!("{chars} симв.: {first}")
}
