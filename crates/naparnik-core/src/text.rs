//! User-facing strings of this crate (Russian). Kept in one place so they can be localised later.
//! Texts sent to the model are in `model_text.rs` (English).

pub(crate) const NO_HOME: &str =
    "не удалось определить каталог настроек пользователя; задайте NAPARNIK_CONFIG_DIR";
pub(crate) const READ_FAILED: &str = "не удалось прочитать файл";
pub(crate) const PARSE_FAILED: &str = "ошибка в файле настроек";
pub(crate) const BAD_ENV: &str = "неверное значение переменной среды";
pub(crate) const BAD_MODE: &str = "нужно одно из: plan, ask, auto-edit, full-auto";
pub(crate) const NOT_A_SWITCH: &str = "нужно 1 или 0 (true/false, yes/no, on/off)";
pub(crate) const NOT_A_NUMBER: &str = "нужно целое неотрицательное число";
pub(crate) const BAD_RATIO: &str = "нужна доля больше 0 и не больше 1, например 0.8";
pub(crate) const BAD_REPLY_LANGUAGE: &str = "нужно auto, detect или английское название языка \
     латинскими буквами, например Russian";
pub(crate) const BAD_PERCENT: &str = "нужно целое число процентов от 0 до 100";
pub(crate) const CHECK_NO_COMMAND: &str =
    "в [[checks]] нужна непустая команда: список аргументов, первый - программа";
pub(crate) const CHECK_BAD_GLOB: &str = "в [[checks]] неверный шаблон glob";
pub(crate) const CHECK_BAD_TIMEOUT: &str = "в [[checks]] timeout_sec должен быть не меньше 1";
pub(crate) const CHECK_BAD_MAX_OUTPUT: &str = "в [[checks]] max_output должен быть не меньше 1";
pub(crate) const HOOK_NO_COMMAND: &str =
    "в [[hooks]] нужна непустая команда: список аргументов, первый - программа";
pub(crate) const HOOK_TOOL_MISPLACED: &str =
    "в [[hooks]] tool задают только для событий before_tool и after_tool";
pub(crate) const HOOK_BAD_TOOL: &str = "в [[hooks]] неверный шаблон tool";
pub(crate) const HOOK_ON_ERROR_MISPLACED: &str =
    "в [[hooks]] on_error задают только для события before_tool";
pub(crate) fn hook_bad_timeout(max: u64) -> String {
    format!("в [[hooks]] timeout_sec должен быть от 1 до {max}")
}
pub(crate) fn pinned_files_changed(files: &str) -> String {
    format!(
        "файлы проекта не те, что были при ответе о доверии, или тогда ещё не закреплялись: \
         {files}. Хуки и серверы MCP проекта с этими файлами в команде не запускаются. Проверьте \
         файлы и подтвердите доверие заново: /trust"
    )
}
/// The refusal of a call by a `before_tool` hook.
pub(crate) fn hook_denied(reason: &str) -> String {
    format!("запрещено хуком: {reason}")
}
pub(crate) fn hook_added_text(chars: usize) -> String {
    format!("Хук добавил к сообщению текст для модели (символов: {chars}).")
}
/// Before the note of an `after_tool` hook in the display of a call.
pub(crate) const HOOK_NOTE: &str = "--- заметка хука ---";
pub(crate) const PROJECT_KEY_IGNORED: &str = "настройка из файла проекта не применяется (её можно задать только у пользователя, в переменной среды или аргументом)";

pub(crate) const PROJECT_NOT_TRUSTED: &str = "не применяются без доверия к проекту в этой сессии \
     (запрещающие правила и понижения действуют всегда)";
pub(crate) const PROJECT_CHANGED_SINCE_TRUST: &str = "не применяются, файл настроек проекта \
     изменился или у прежней записи нет отпечатка. Подтвердите доверие заново.";

pub(crate) const KEY_MISSING: &str = "ключ API не найден";
/// What to do without a key (every user has an own key; no keys in builds or installers).
/// Shown when no key is found (the dialogue, `exec`, `doctor`); the same lines, word for word,
/// end `scripts/install.sh` and `scripts/install.ps1` when no key is there (checked by
/// crates/naparnik-cli/tests/install_sh.rs).
pub const KEY_HELP: [&str; 3] = [
    "Сохраните ключ командой naparnik login или задайте переменную NAPARNIK_API_KEY.",
    "Ключ у каждого пользователя свой: получите его на portal.1c.ru, раздел \"Ключи доступа\".",
    "Тариф: code.1c.ai/tokens.",
];
pub(crate) const KEY_FILE_MISSING: &str = "файл ключа из настройки api_key_file не найден";
pub(crate) const KEY_INVALID: &str = "ключ API не подходит";
pub(crate) const KEY_LOGIN_HINT: &str = "проверьте ключ и сохраните его заново: `naparnik login`";
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) const KEY_PERMISSIONS: &str =
    "файл ключа доступен другим пользователям; выполните: chmod 600";

pub(crate) const SOURCE_ENV: &str = "переменная NAPARNIK_API_KEY";
pub(crate) const SOURCE_SETTINGS_FILE: &str = "файл из настройки api_key_file";
pub(crate) const SOURCE_DEFAULT_FILE: &str = "файл ключа";

// Permissions (`permissions.rs`, `refusal.rs`): reasons shown with an approval request or a refusal.
pub(crate) const OUTSIDE_PROJECT: &str = "вне каталога проекта";
pub(crate) const SECRET_FILE: &str = "доступ к файлам с секретами и к ключу программы запрещён";
pub(crate) const DENIED_BY_RULE: &str = "запрещено правилом";
pub(crate) const ASK_BY_RULE: &str = "нужно подтверждение по правилу";
pub(crate) const PROJECT_META_WRITE: &str =
    "запись в настройки проекта или служебные файлы Git требует подтверждения";
pub(crate) const PLAN_READ_ONLY: &str = "в режиме plan разрешено только чтение";
/// The mode as shown while confirmations are off (`full-auto, без подтверждений`).
pub(crate) const NO_CONFIRMATIONS: &str = "без подтверждений";

// Dangerous commands (`danger.rs`): the line shown with the question, then the group.
pub(crate) const DANGEROUS_COMMAND: &str = "опасная команда";
pub(crate) const DANGER_DELETE: &str = "удаление файлов";
pub(crate) const DANGER_GIT: &str = "необратимая операция git";
pub(crate) const DANGER_PRIVILEGE: &str = "повышение прав";
pub(crate) const DANGER_DISK: &str = "работа с дисками";
pub(crate) const DANGER_SYSTEM: &str = "завершение работы системы или процессов";
pub(crate) const DANGER_DOWNLOAD_RUN: &str = "загрузка и запуск кода";
pub(crate) const DANGER_PERMISSIONS: &str = "массовая смена прав";
pub(crate) const PLAN_MCP_NOT_ALLOWED: &str = "в режиме plan инструменты MCP выполняются только \
     по явному правилу allow (например, allow = [\"mcp__сервер__*\"])";

// Permission rule syntax errors.
pub(crate) const RULE_EMPTY: &str = "пустое правило разрешений";
pub(crate) const RULE_NO_TOOL: &str = "в правиле не указан инструмент";
pub(crate) const RULE_BAD_TOOL: &str = "недопустимое имя инструмента в правиле (только латинские \
     буквы, цифры, _ и -; у инструментов MCP допустима * после имени сервера: mcp__сервер__get_*, и mcp__*)";
pub(crate) const RULE_UNBALANCED: &str =
    "непарные скобки в правиле; ожидается `инструмент` или `инструмент(образец)`";
pub(crate) const RULE_EMPTY_PATTERN: &str = "пустой образец в скобках правила";
// Engine (`engine.rs`, `refusal.rs`): how refused and closed calls look on the screen (the model
// gets the English texts of `model_text.rs`) and notices for the user.
// Keep INTERRUPTED, NOT_STARTED and CLOSED_BEFORE_INPUT distinct and stable for journal replay.
pub(crate) const INTERRUPTED: &str = "Прервано пользователем";
pub(crate) const NOT_STARTED: &str = "Ход прерван до запуска инструмента";
pub(crate) const TOOL_GONE: &str = "Инструмент больше недоступен";
pub(crate) const APPROVAL_REFUSED: &str = "Сервис отклонил разрешение на вызов инструмента";
pub(crate) const NON_INTERACTIVE: &str = "запуск без интерфейса: действие не разрешено режимом";
pub(crate) const USER_DENIED: &str = "Пользователь отказал в выполнении этого вызова";
pub(crate) const CLOSED_BEFORE_INPUT: &str =
    "Вызов не выполнен: пользователь отправил новое сообщение";
pub(crate) const ROUND_LIMIT_STOP: &str =
    "Ход остановлен: достигнут предел раундов за ход, пользователь не разрешил продолжать";
pub(crate) const AGENT_FINISHING: &str = "Вызов не выполнен: агента попросили закончить";
/// In recaps and lists instead of a request of the program to repair the answer of
/// `exec --output-schema`.
pub(crate) const REPAIR_LINE: &str = "(программа: исправить ответ по схеме)";

// Answers to the questions about agents (`protocol.rs`), the same in both front ends. With the
// number and the key they fit a dialog of 40 columns; the one without a sandbox takes two lines.
pub(crate) const AGENTS_ALWAYS: &str = "Да, всегда: агенты без вопросов";
pub(crate) const AGENTS_ALWAYS_UNSANDBOXED: &str =
    "Да, всегда: агенты без вопросов и без песочницы";
pub(crate) const AGENT_FINISH: &str = "Закончить и отдать найденное";

pub(crate) const NOTHING_TO_COMPACT: &str = "диалога ещё нет: сжимать нечего";
pub(crate) const COMPACT_INTERRUPTED: &str = "сжатие диалога прервано";

/// Why the round limit asks to continue.
pub(crate) fn round_limit(max: u32) -> String {
    format!("достигнут предел раундов за ход ({max})")
}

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

/// The middle of a long tool result as the screen shows it (the model gets
/// `model_text::omitted`).
pub(crate) fn omitted(chars: usize) -> String {
    format!("[… пропущено символов: {chars} …]")
}

/// The screen line for call arguments that are not JSON (the model gets
/// `model_text::bad_arguments`).
pub(crate) fn bad_arguments(error: &str) -> String {
    format!("аргументы вызова - не JSON: {error}")
}

/// A notice when an "allow always" rule could not be added or saved.
pub(crate) fn rule_not_saved(rule: &str, error: &str) -> String {
    format!("правило {rule} не сохранено: {error}")
}

pub(crate) const AGENTS_SAVED: &str =
    "Агенты этого проекта теперь работают без вопросов. Вернуть вопросы: /agents ask";
/// After `/agents ask`.
pub(crate) const AGENTS_ASK: &str = "Агенты этого проекта снова спрашивают разрешение";
pub(crate) fn agents_ask_not_saved(error: &str) -> String {
    format!(
        "агенты снова спрашивают разрешение, но только до конца сеанса: сохранённый ответ \
         не удалось убрать: {error}"
    )
}
pub(crate) fn agents_not_saved(error: &str) -> String {
    format!("агенты работают без вопросов только до конца сеанса, ответ не сохранён: {error}")
}

/// [`crate::protocol::Event::ResumeFailed`] for a 404.
pub(crate) const CONVERSATION_DELETED: &str =
    "диалог удалён на сервере; следующее сообщение начнёт новый диалог (журнал сеанса сохранён)";

/// [`crate::protocol::Event::ResumeFailed`] for another refusal (e.g. 403).
pub(crate) fn conversation_unavailable(error: &str) -> String {
    format!(
        "диалог недоступен: {error}; следующее сообщение начнёт новый диалог (журнал сеанса сохранён)"
    )
}

/// A warning when the conversation of a resumed session could not be checked.
pub(crate) fn resume_unchecked(error: &str) -> String {
    format!("не удалось проверить диалог на сервере, продолжаю его: {error}")
}

pub(crate) const COMPACT_LIMITED: &str = "диалог сжат не полностью (compact_limited): контекст \
     почти исчерпан, начните новый диалог командой /new";

/// A warning when an automatic compaction failed (the turn goes on).
pub(crate) fn auto_compact_failed(error: &str) -> String {
    format!("автоматическое сжатие диалога не удалось: {error}")
}

pub(crate) const LIMIT_5H: &str = "лимит за 5 часов";
pub(crate) const LIMIT_WEEK: &str = "недельный лимит";

/// `сброс 2026-12-18 03:43`: the reset time in `tz` ([`crate::time::local_time`]).
fn resets(limit: &naparnik_api::BudgetLimit, tz: &jiff::tz::TimeZone) -> String {
    match limit.resets_at.as_deref() {
        Some(at) => format!("сброс {}", crate::time::local_time(at, tz)),
        None => "время сброса неизвестно".to_owned(),
    }
}

/// The warning when a limit reaches `budget.warn_percent` (once per limit and session).
pub(crate) fn budget_warning(
    name: &str,
    limit: &naparnik_api::BudgetLimit,
    tz: &jiff::tz::TimeZone,
) -> String {
    format!(
        "{name} израсходован на {} %, {}",
        limit.used_percent,
        resets(limit, tz)
    )
}

/// Short form for the "continue?" request at `budget.stop_percent`.
pub(crate) fn budget_summary(over: &[(&str, naparnik_api::BudgetLimit)]) -> String {
    over.iter()
        .map(|(name, l)| format!("{name}: {} %", l.used_percent))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The reason of the "continue?" request and the `exec` refusal at `budget.stop_percent`.
pub(crate) fn budget_stop(
    over: &[(&str, naparnik_api::BudgetLimit)],
    tz: &jiff::tz::TimeZone,
) -> String {
    let limits = over
        .iter()
        .map(|(name, l)| {
            format!(
                "{name} израсходован на {} % ({})",
                l.used_percent,
                resets(l, tz)
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    format!("лимит почти исчерпан: {limits}")
}

/// A notice when the session journal could not be written (it is switched off).
pub(crate) fn journal_failed(error: &str) -> String {
    format!("журнал сеанса не записан, запись журнала отключена: {error}")
}

/// The calls may already be closed after a resume or a timeout.
pub(crate) fn restored_calls_dropped(error: &str) -> String {
    format!(
        "сервер не принял результаты. Возможно, вызовы уже закрыты. Напарник больше не \
         будет отправлять эти результаты ({error})"
    )
}

/// Only results still pending will be sent again.
pub(crate) fn close_failed(error: &str, pending: bool) -> String {
    let message = if pending {
        "сервер не подтвердил приём результатов. Перед следующим сообщением Напарник отправит их ещё раз"
    } else {
        "ответ сервера пришёл не полностью. Напарник не будет отправлять результаты повторно"
    };
    format!("{message} ({error})")
}

// Saving settings (`config/persist.rs`).
pub(crate) fn linked_project_settings(link: &std::path::Path) -> String {
    format!(
        "Настройки проекта по ссылке {} не применяются. Замените ссылку обычным каталогом или файлом.",
        link.display()
    )
}
pub(crate) const INVALID_ALLOW: &str =
    "Личные разрешения проекта повреждены или недоступны. Правила пропущены.";
pub(crate) fn both_project_files(new: &str) -> String {
    format!(
        "Найдены два файла настроек проекта. Применяется только {new}, .naparnik/config.toml пропущен."
    )
}
pub(crate) fn legacy_project_file(new: &str) -> String {
    format!("Используется .naparnik/config.toml. Перенесите его вручную в {new}.")
}
pub(crate) const PERSIST_NOT_REGULAR: &str =
    "это не обычный файл или каталог: настройки не сохранены";
pub(crate) const PERSIST_BUSY: &str = "файл занят, повторите сохранение через несколько секунд";

// Session journal (`session/`).
pub(crate) const JOURNAL_READ_FAILED: &str = "не удалось прочитать журнал сеанса";
pub(crate) const JOURNAL_BAD_HEADER: &str = "в журнале сеанса нет правильного заголовка";
pub(crate) const JOURNAL_UNSUPPORTED_VERSION: &str =
    "журнал сеанса записан более новой версией программы; версия формата";
pub(crate) const JOURNAL_BAD_LINE: &str = "ошибка в журнале сеанса, строка";
pub(crate) const SESSION_LOCKED: &str =
    "сессия уже открыта другим процессом; закройте его или дождитесь его завершения";
pub(crate) const SESSION_LOCK_PID: &str = "pid";
pub(crate) const SESSION_LOCK_SINCE: &str = "открыта с";
pub(crate) const SESSION_LOCK_UNKNOWN: &str = "(pid неизвестен: файл блокировки не читается)";
pub(crate) const SESSION_LOCK_FAILED: &str = "не удалось создать файл блокировки сессии";

// MCP servers (`config/mcp.rs`).
pub(crate) const MCP_SERVER: &str = "сервер MCP";
pub(crate) const MCP_BAD_NAME: &str =
    "имя сервера может состоять только из строчных латинских букв, цифр и '-'";
pub(crate) const MCP_RESERVED_NAME: &str = "имя занято встроенным инструментом Напарника \
     (syntax-checker, knowledge-hub, web); выберите другое имя";
pub(crate) const MCP_ONE_TRANSPORT: &str =
    "у сервера MCP должно быть задано ровно одно из: command (процесс) или url (HTTP)";
pub(crate) const MCP_HEADERS_WITHOUT_URL: &str = "headers задаются только для сервера с url";
pub(crate) const MCP_ID_WITHOUT_URL: &str = "oauth_client_id задаётся только для сервера с url";
pub(crate) const MCP_PROCESS_FIELDS_WITH_URL: &str =
    "args, env и cwd задаются только для сервера с command";
pub(crate) const MCP_SANDBOX_WITH_URL: &str = "sandbox задаётся только для сервера с command: \
     сервер с url запускает не naparnik";
pub(crate) const MCP_IN_SANDBOX: &str = "в песочнице";
pub(crate) const MCP_WITHOUT_SANDBOX: &str = "без песочницы";
pub(crate) const MCP_EMPTY_COMMAND: &str = "пустая команда сервера MCP";
pub(crate) const MCP_BAD_URL: &str = "url сервера MCP должен начинаться с http:// или https://";
pub(crate) const MCP_ZERO_TIMEOUT: &str =
    "startup_timeout_sec и tool_timeout_sec должны быть больше нуля";
pub(crate) const MCP_SCRUBBED_VAR: &str = "переменная с ключом Напарника не передаётся серверам \
     MCP (ни в env, ни ссылкой ${...})";
pub(crate) const MCP_LOADER_VAR: &str = "с sandbox = true эту переменную задать нельзя: она \
     подействует на программу песочницы, которая запускается до изоляции; если она нужна серверу, \
     задайте её в скрипте, который его запускает";
pub(crate) fn mcp_variables(names: &str) -> String {
    format!("получает переменные среды: {names}")
}
pub(crate) const MCP_PROJECT_REPLACES_USER: &str =
    "сервер из настроек проекта заменяет сервер пользователя с тем же именем";
pub(crate) const MCP_VAR_NOT_SET: &str = "не задана переменная среды";

/// `NAPARNIK.md` found where it used to be read (`preamble::LEGACY_RULES_FILE`); the paths follow.
pub(crate) const LEGACY_RULES_IGNORED: &str =
    "NAPARNIK.md больше не читается, перенесите правила в AGENTS.md или .workmate/WORKMATE.md";

// 1C project detection (`onec`).
pub(crate) const ONEC_KIND_CONFIGURATION: &str = "Конфигурация";
pub(crate) const ONEC_KIND_EXTENSION: &str = "Расширение";
pub(crate) const ONEC_KIND_EXTERNAL_PROCESSOR: &str = "Внешняя обработка";
pub(crate) const ONEC_KIND_EXTERNAL_REPORT: &str = "Внешний отчёт";
pub(crate) const ONEC_FORMAT_CONFIGURATOR: &str = "выгрузка Конфигуратора";
pub(crate) const ONEC_FORMAT_EDT: &str = "проект EDT";
pub(crate) const ONEC_PATH: &str = "каталог";
pub(crate) const ONEC_FILE: &str = "файл";
pub(crate) const ONEC_COMPATIBILITY: &str = "совместимость";
pub(crate) const ONEC_PLATFORM: &str = "платформа";
pub(crate) const ONEC_BSL_ONLY: &str = "проект 1С не найден, есть файлы .bsl, например";
pub(crate) const ONEC_NONE: &str = "проект 1С не найден";
pub(crate) const ONEC_TRUNCATED: &str = "(поиск ограничен: просмотрены не все каталоги)";
// The command sandbox (`config::sandbox`, `crate::sandbox`).
pub(crate) const SANDBOX_PATH_RELATIVE: &str =
    "в [sandbox] writable и readable нужен абсолютный путь или путь от ~";
/// Why there is a sandbox at all; the line under its state in `naparnik doctor`.
pub(crate) const SANDBOX_PURPOSE: &str =
    "  Песочница нужна, чтобы ошибочная команда модели не испортила файлы вне проекта";
pub(crate) const SANDBOX_LABEL: &str = "Песочница команд";
pub(crate) const SANDBOX_NO_BACKEND: &str = "нет";
pub(crate) const SANDBOX_NOT_BUILT_IN: &str = "механизм песочницы для этой ОС ещё не подключён";
pub(crate) const BWRAP_NOT_FOUND: &str = "bwrap не найден в /usr/bin, /bin, /usr/local/bin и в PATH \
     вне проекта и каталогов для записи (установите пакет bubblewrap)";
pub(crate) const BWRAP_PROBE_FAILED: &str = "bwrap не запускается";
pub(crate) const SANDBOX_STATE_ACTIVE: &str = "включена";
pub(crate) const SANDBOX_STATE_UNAVAILABLE: &str = "недоступна";
pub(crate) const SANDBOX_STATE_OFF: &str = "выключена (sandbox.mode = \"off\")";
pub(crate) const SANDBOX_THEN_PLAIN: &str = "команды выполняются без изоляции";
pub(crate) const SANDBOX_THEN_REFUSED: &str =
    "команды не выполняются (sandbox.mode = \"required\")";
pub(crate) const SANDBOX_NETWORK_ON: &str = "сеть разрешена";
pub(crate) const SANDBOX_NETWORK_OFF: &str = "сеть запрещена";
pub(crate) const SANDBOX_DOCTOR_REFUSES: &str =
    "Песочница не запустит ни одной команды этого проекта";
pub(crate) const SANDBOX_REFUSED: &str =
    "команда не запущена: песочница не может безопасно применить ограничения";
pub(crate) const SANDBOX_CLOSED: &str = "команда не запущена: сеанс уже закончился";
pub(crate) const SANDBOX_REQUIRED_UNAVAILABLE: &str =
    "команда не запущена: в настройках sandbox.mode = \"required\", а песочница недоступна";
pub(crate) const SANDBOX_AUTO_UNAVAILABLE: &str =
    "песочница команд недоступна, команды выполняются без изоляции";
pub(crate) const SANDBOX_UNSAFE_PATH: &str = "путь нельзя безопасно передать песочнице";
pub(crate) const SANDBOX_SCAN_DIRECTORY: &str = "не удалось проверить содержимое каталога";
pub(crate) const SANDBOX_ROOT_WRITE_ROOT: &str = "корень файловой системы / не может быть \
    каталогом записи песочницы (корень проекта или [sandbox] writable): команды могли бы писать \
    везде; запустите naparnik в каталоге проекта или уберите \"/\" из [sandbox] writable";
/// The refusal on a processor bwrap has no socket filter for.
pub(crate) fn sandbox_no_socket_filter(arch: &str) -> String {
    format!(
        "для процессора {arch} нет фильтра Unix-сокетов, а без него команда без сети не запускается; \
         разрешите сеть (network = true в [sandbox]) или выключите песочницу (mode = \"off\")"
    )
}
/// The refusal where bwrap does not start with its socket filter (`why`: what it said).
pub(crate) fn sandbox_socket_filter_fails(why: &str) -> String {
    format!(
        "bwrap не запускается с фильтром сокетов (seccomp), а без него команда без сети не \
         запускается: {why}; разрешите сеть (network = true в [sandbox]) или выключите песочницу \
         (mode = \"off\")"
    )
}
/// The refusal where a trial start of the sandbox did not end in time.
pub(crate) fn sandbox_start_hangs(why: &str) -> String {
    format!(
        "неизвестно, работает ли песочница: {why}; перезапустите naparnik или, если готовы \
         выполнять команды без изоляции, выключите песочницу: mode = \"off\" в [sandbox] своих \
         настроек"
    )
}
pub(crate) const SANDBOX_TOO_MANY_SECRETS: &str =
    "в проекте слишком много секретных файлов для песочницы, предел";

/// The refusal when the project is too big to find every secret file in it before a command
/// (bwrap, [`crate::sandbox::SandboxError::TooManyEntries`]): what to do about it. The model
/// gets [`crate::model_text::sandbox_too_many_entries`].
pub(crate) fn sandbox_too_many_entries(limit: usize) -> String {
    format!(
        "в проекте и добавленных каталогах слишком много файлов, чтобы перед командой найти все \
         секретные (больше {limit} записей; каталоги из [sandbox] readable тоже считаются); \
         запустите naparnik в каталоге поменьше, не добавляйте большой каталог через --add-dir \
         или /add-dir, уберите большой каталог из readable или выключите песочницу \
         настройкой [sandbox] mode = \"off\" в пользовательских настройках (команды тогда \
         выполняются без изоляции)"
    )
}
/// The refusal when bwrap would need more mounts than it allows
/// ([`crate::sandbox::SandboxError::TooManyMounts`]).
pub(crate) fn sandbox_too_many_mounts(limit: usize) -> String {
    format!(
        "в проекте слишком много защищённых путей для песочницы (больше {limit} точек \
         монтирования); запустите naparnik в каталоге поменьше, не добавляйте большой каталог \
         через --add-dir или /add-dir, уберите большой каталог из [sandbox] writable или выключите песочницу настройкой [sandbox] mode = \"off\" в \
         пользовательских настройках (команды тогда выполняются без изоляции)"
    )
}

/// The refusal when the project holds too many directories with a file named `HEAD`
/// ([`crate::sandbox::SandboxError::TooManyHeadDirs`]).
pub(crate) fn sandbox_too_many_head_dirs(limit: usize) -> String {
    format!(
        "в проекте слишком много каталогов с файлом HEAD вне .git (тестовых репозиториев) для \
         песочницы (больше {limit}); запустите naparnik в каталоге поменьше или выключите \
         песочницу настройкой [sandbox] mode = \"off\" в пользовательских настройках"
    )
}

/// The refusal when a protected path that existed at the start of the session is gone
/// ([`crate::sandbox::SandboxError::ProtectedPathGone`]).
pub(crate) fn sandbox_protected_path_gone(path: &std::path::Path) -> String {
    format!(
        "защищённого пути {} больше нет (он был в начале сессии; переименован или удалён вне \
         песочницы): песочница больше не может его защитить; верните его на место или начните \
         новую сессию",
        path.display()
    )
}
pub(crate) const SEATBELT_MISSING: &str = "нет программы sandbox-exec";
pub(crate) const SEATBELT_PROBE_FAILED: &str = "sandbox-exec не запускает команды";
pub(crate) const SEATBELT_PROFILE_REJECTED: &str =
    "sandbox-exec не принимает профиль песочницы этой сессии";
pub(crate) const SEATBELT_BAD_SECRET_FORM: &str =
    "имя секретного файла нельзя выразить в профиле Seatbelt";
pub(crate) const UNSANDBOXED_NON_INTERACTIVE: &str = "запуск без интерфейса: команду без песочницы \
     некому подтвердить, она не выполнена";

/// The reason line of the question about a run without the sandbox; the model's `why` as one
/// paragraph of at most [`crate::display::REASON_CHARS`] characters.
pub(crate) fn unsandboxed_reason(why: &str) -> String {
    let why = crate::display::paragraph(why, crate::display::REASON_CHARS);
    format!("команда будет выполнена БЕЗ изоляции (песочницы); причина: {why}")
}

/// Slash commands (`crate::slash::COMMANDS`): the descriptions in `/help` and in the TUI's
/// completion list, and the arguments shown after the name.
pub(crate) const CMD_HELP: &str = "команды и клавиши";
pub(crate) const CMD_NEW: &str = "начать новый диалог";
pub(crate) const CMD_RESUME_ARGS: &str = "[номер]";
pub(crate) const CMD_RESUME: &str =
    "продолжить другую сессию этого проекта (без номера - выбрать из списка)";
pub(crate) const CMD_REWIND: &str = "вернуть файлы и разговор к прежнему сообщению";
pub(crate) const CMD_SESSIONS: &str = "сохранённые сессии";
pub(crate) const CMD_TRUST: &str = "Показать или изменить доверие к настройкам проекта";
pub(crate) const CMD_STATUS: &str = "коротко о сеансе: режим, лимиты, проект (all - всё подробно)";
pub(crate) const STATUS_USAGE: &str = "Укажите: /status или /status all";
pub(crate) const CMD_AGENTS_ARGS: &str = "[ask | run <имя> <задача>]";
pub(crate) const CMD_AGENTS: &str = "агенты: спрашивают ли разрешение (ask - вернуть вопросы) \
     и список своих (run <имя> <задача> - запустить)";
pub(crate) const AGENTS_USAGE: &str =
    "Укажите: /agents, /agents ask или /agents run <имя> <задача>";
pub(crate) fn no_agent(name: &str, known: &[&str]) -> String {
    let name = crate::display::sanitize(name);
    if known.is_empty() {
        return format!("Нет агента {name}: файлов .workmate/agents/<имя>.md не найдено");
    }
    let known = known.join(", ");
    format!(
        "Нет агента {name}. Есть: {}",
        crate::display::sanitize(&known)
    )
}
pub(crate) const CMD_RESEARCH_ARGS: &str = "<вопрос>";
pub(crate) const CMD_RESEARCH: &str = "попросить модель запустить одного агента-исследователя";
pub(crate) const CMD_RESEARCH_USAGE: &str = "/research <вопрос>";
pub(crate) const CMD_FIND_ARGS: &str = "[текст]";
pub(crate) const CMD_FIND: &str =
    "поиск в загруженной истории TUI; без текста - к последнему сообщению";
pub const CMD_FIND_UNAVAILABLE: &str =
    "Поиск доступен только в адаптивном терминальном интерфейсе.";
pub(crate) const CMD_FINISH: &str = "работающие агенты заканчивают и отдают найденное (только TUI)";
pub const CMD_FINISH_UNAVAILABLE: &str = "Команда /finish работает только в терминальном \
     интерфейсе (TUI). Здесь ответьте o на вопрос агента.";
pub(crate) const CMD_MOUSE: &str =
    "передать мышь терминалу или вернуть прокрутку диалога колесом (только TUI)";
pub const CMD_MOUSE_UNAVAILABLE: &str = "Мышь нужна только терминальному интерфейсу (TUI).";
/// `/context` and `/status`.
pub(crate) const CMD_VIEW_ARGS: &str = "[all]";
pub(crate) const CMD_CONTEXT: &str =
    "из чего состоит контекст разговора (all - каждый инструмент и файл инструкций)";
pub(crate) const CMD_CONTEXT_NOTE: &str = "сервер Напарника сам добавляет к каждому запросу свой \
     служебный промпт, ~5,3 тыс. токенов: даже \"привет\" стоит несколько тысяч токенов";
pub(crate) const CONTEXT_USAGE: &str = "Укажите: /context или /context all";
pub(crate) const CMD_DIFF_ARGS: &str = "[stat]";
pub(crate) const CMD_DIFF: &str = "изменения по файлам (stat - только сводка)";
pub(crate) const DIFF_USAGE: &str = "Укажите: /diff или /diff stat";
pub(crate) const CMD_INIT: &str = "описать проект для модели в AGENTS.md";
pub(crate) const CMD_REVIEW_ARGS: &str = "[ветка|коммит]";
pub(crate) const CMD_REVIEW: &str = "проверить изменения, ветку или коммит, не меняя файлы";
pub(crate) const CMD_COMMIT: &str = "сделать коммит в стиле истории, без отправки";
pub(crate) const REVIEW_READ_ONLY: &str =
    "при /review файлы не меняются: правки и инструменты MCP отклоняются";
pub(crate) const CMD_MODE_ARGS: &str = "<режим>";
pub(crate) const CMD_MODE: &str = "режим разрешений: plan, ask, auto-edit, full-auto";
pub(crate) const CMD_BUDGET: &str = "лимиты ключа";
pub(crate) const CMD_COMPACT_ARGS: &str = "[указание]";
pub(crate) const CMD_COMPACT: &str = "сжать диалог на сервере";
pub(crate) const CMD_TOOLS: &str = "инструменты агента";
pub(crate) const CMD_HOOKS: &str = "хуки: откуда они и работают ли";
pub(crate) const CMD_PS_ARGS: &str = "[stop <номер|all>]";
pub(crate) const CMD_PS: &str = "фоновые команды модели; /ps stop <номер|all> - остановить";
pub(crate) const CMD_BTW: &str = "вопрос в сторону: без инструментов и без записи в разговор";
pub(crate) const CMD_BTW_USAGE: &str = "Укажите вопрос: /btw <вопрос>";
pub(crate) const CMD_CONFIG_ARGS: &str = "[имя значение]";
pub(crate) const CMD_CONFIG: &str = "настройки пользователя: показать и изменить простые";
pub(crate) const CMD_EXIT: &str = "выход (или Ctrl+C дважды)";
pub(crate) const CMD_QUIT: &str = "то же, что /exit";

/// The refusal when the session's private `/tmp` cannot be made or was replaced
/// ([`crate::sandbox::SandboxError::PrivateTmp`]).
pub(crate) fn sandbox_private_tmp(
    dir: &std::path::Path,
    problem: &crate::sandbox::bwrap::TmpProblem,
) -> String {
    use crate::sandbox::bwrap::TmpProblem;
    let other_dir = "укажите каталог данных на другой файловой системе (NAPARNIK_DATA_DIR) или \
                     выключите песочницу";
    let why = match problem {
        TmpProblem::NoDataDir => "у сессии нет каталога данных программы".to_owned(),
        TmpProblem::ReadOnly => format!("файловая система только для чтения; {other_dir}"),
        TmpProblem::NoExec => format!(
            "файловая система смонтирована с noexec (из /tmp команд не запускались бы \
             программы); {other_dir}"
        ),
        TmpProblem::Replaced => "это уже не каталог, который сделала сессия (подменён или \
                                 заменён ссылкой); начните новую сессию"
            .to_owned(),
        TmpProblem::Io(e) => format!("не удалось создать: {e}"),
    };
    format!(
        "временный каталог песочницы (её /tmp) {}: {why}",
        dir.display()
    )
}

/// The refusal when a symlink inside a write root lies on the way to a protected path
/// ([`crate::sandbox::SandboxError::ProtectedSymlink`]).
pub(crate) fn sandbox_protected_symlink(path: &std::path::Path) -> String {
    format!(
        "{} - символическая ссылка на пути к тому, что песочница защищает (настройки и данные \
         naparnik, профили и секреты домашнего каталога), внутри каталога, доступного командам \
         на запись: песочница Linux защищает то, на что ведёт ссылка, но не саму ссылку \
         (команда могла бы заменить её своим каталогом или файлом); запустите naparnik в \
         каталоге проекта, замените ссылку настоящим каталогом или файлом или выключите песочницу",
        path.display()
    )
}
