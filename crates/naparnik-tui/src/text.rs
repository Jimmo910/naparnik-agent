//! User-facing strings of this crate (Russian). Kept in one place so they can be localised later.

use naparnik_core::config::ThemeName;

pub const REPL_PROMPT: &str = "> ";
pub(crate) const DRAFT_CONTINUED: &str = "Текст остался в черновике. Поле ответа пусто.\r\n\
     Ответьте, когда пройдёт около двух секунд после последней клавиши.\r\n";
pub(crate) const ANSWER_EMPTY: &str =
    "Поле ответа пусто. Подождите около двух секунд и повторите ввод.\r\n";
pub(crate) const QUESTION_ESCAPE: &str =
    "Esc не закрывает вопрос. Введите ответ и нажмите Enter. Ctrl+C прервёт работу.\r\n";

/// Shown before the final text of an answer when it differs from the streamed one (same wording
/// as the line renderer).
pub(crate) const FINAL_TEXT_DIFFERS: &str = "итоговый текст отличается от показанного:";

/// Hint in the empty input field of the input widget ([`crate::input`]).
pub(crate) const INPUT_HINT: &str = "Сообщение (/ команды, @ файлы)";
/// Under the `@` popup when the file list was cut ([`crate::input::MAX_FILES`]).
pub(crate) const FILES_CUT: &str = "Список файлов обрезан: @ видит не все";
/// Status line: local transcript search.
pub(crate) const FIND_LABEL: &str = "Поиск:";
pub(crate) const FIND_KEYS: &str = "F3/Shift+F3 · /find - к хвосту";
pub(crate) const FIND_NO_MATCHES: &str = "Совпадений нет · /find - к хвосту";
/// Status line: the permission mode.
pub(crate) const STATUS_MODE: &str = "режим";
/// Status line: the share of the context window in use.
pub(crate) const STATUS_CONTEXT: &str = "контекст";
/// Status line: the limits of the account.
pub(crate) const STATUS_5H: &str = "5 ч";
pub(crate) const STATUS_WEEK: &str = "неделя";
/// Status line: the trust mark of the project.
pub(crate) const STATUS_TRUSTED: &str = "✓ доверенный";
pub(crate) const STATUS_NOT_TRUSTED: &str = "✗ недоверенный";
/// Status line while a turn runs: "думает… 12 с · 340 ток.".
pub(crate) const STATUS_THINKING: &str = "думает…";
/// The same while the user's own `!` command runs.
pub(crate) const STATUS_RUNNING: &str = "выполняется…";
/// Status line while a turn waits for the answer to a dialog (the model's timer stands).
pub(crate) const STATUS_WAITING: &str = "ждёт ответа";
/// The window title's other states and the notifications (`notify`).
pub(crate) const TITLE_WORKING: &str = "работает";
pub(crate) const TITLE_READY: &str = "готово";
pub(crate) const NOTIFY_DONE: &str = "Напарник: ход закончен";
pub(crate) const NOTIFY_QUESTION: &str = "Напарник: нужен ваш ответ";

/// `<project> - Напарник (<state>)`; without the name where the project has none.
pub(crate) fn window_title(project: &str, state: &str) -> String {
    match project {
        "" => format!("Напарник ({state})"),
        _ => format!("{project} - Напарник ({state})"),
    }
}

/// A notification: the fixed text and the project's name.
pub(crate) fn notification(what: &str, project: &str) -> String {
    match project {
        "" => what.to_owned(),
        _ => format!("{what} ({project})"),
    }
}
pub(crate) const STATUS_SECONDS: &str = "с";
pub(crate) const STATUS_MINUTES: &str = "мин";
pub(crate) const STATUS_TOKENS: &str = "ток.";
pub(crate) const STATUS_INTERRUPT: &str = "Esc - прервать";
/// The same while a command runs that can go to the background.
pub(crate) const STATUS_INTERRUPT_OR_MOVE: &str = "Esc - прервать, Ctrl+B - в фон";
/// Status line after a first Ctrl+C on an empty field.
pub(crate) const STATUS_QUIT_HINT: &str = "Ctrl+C ещё раз - выход";

/// Result marks of tool calls.
pub(crate) const TOOL_TIMEOUT: &str = "тайм-аут";
pub(crate) const TOOL_REJECTED: &str = "отклонено";
pub(crate) const TOOL_INTERRUPTED: &str = "прервано";
pub(crate) const TOOL_MISSING: &str = "не найдено";
/// A server tool is being run by the server.
pub(crate) const SERVER_TOOL_RUNNING: &str = "выполняется на сервере:";

/// The separator above the input field while the dialogue is scrolled up: with something new
/// below, and without.
pub(crate) const SCROLLED_NEW: &str = "↓ ниже есть новое · Ctrl+End";
pub(crate) const SCROLLED: &str = "↓ Ctrl+End - в конец";
/// `/mouse`.
pub(crate) const MOUSE_ON: &str =
    "Мышь у программы: колесо прокручивает диалог, выделенный текст копируется сам.";
pub(crate) const MOUSE_OFF: &str =
    "Мышь у терминала: текст выделяется как обычно, диалог прокручивают клавиши (/help).";

/// Status line after a selection was copied.
pub(crate) const COPIED: &str = "скопировано";
pub(crate) const COPIED_BY_TERMINAL: &str = "передано в буфер обмена терминала (OSC 52)";
pub(crate) const NOT_COPIED: &str = "не скопировано";

/// Header of the plan panel.
pub(crate) const PLAN: &str = "План";

/// History notes.
pub(crate) const WARNING: &str = "предупреждение";
pub(crate) const ERROR: &str = "ошибка";
pub(crate) const COMPACTED: &str = "контекст сжат";
pub(crate) const TURN_INTERRUPTED: &str = "прервано";
/// Slash commands.
pub(crate) const UNKNOWN_COMMAND: &str = "Неизвестная команда (см. /help):";
pub(crate) const MODE_USAGE: &str = "Укажите режим: /mode plan | ask | auto-edit | full-auto";
pub(crate) const MODE_SET: &str = "Режим:";
pub(crate) const NEW_CONVERSATION: &str = "Начат новый диалог.";
pub(crate) const RESUME_NONE: &str = "Других сессий в этом проекте нет.";
pub(crate) const RESUME_BAD_NUMBER: &str = "Нет сессии с таким номером:";
pub(crate) const RESUME_TITLE: &str = "Сессии этого проекта (новые сверху):";
pub(crate) const RULES_TITLE: &str = "Открыть файл правил:";
pub(crate) const RULES_KEYS: &str = "↑↓ - выбор, Enter - открыть, Esc - закрыть";
pub(crate) const RULES_PATH: &str = "Файл правил открыт в редакторе, изменения подействуют со \
     следующего сообщения:";
pub(crate) const RESUME_KEYS: &str = "буквы - поиск, ↑↓ - выбор, Enter - продолжить, Esc - отмена";
pub(crate) const RESUME_SEARCH: &str = "Поиск:";
/// The second line of the keys: letters are the search, so these are not letters.
pub(crate) const RESUME_MANAGE_KEYS: &str = "Del - удалить, Ctrl+A - в архив";
/// "Удалить сессию 2? y - да, n - нет".
pub(crate) const RESUME_DELETE_ASK: &str = "Удалить сессию";
pub(crate) const RESUME_DELETE_ANSWERS: &str = "? y - да, n - нет";
pub(crate) const RESUME_DELETE_WITH: &str = "Вместе с диалогом на сервере:";
pub(crate) const RESUME_DELETE_HISTORY: &str =
    "Отправленные сообщения останутся в истории ввода (↑).";
/// In front of the title of a session being deleted.
pub(crate) const RESUME_REMOVING: &str = "удаляется… ";
pub(crate) const RESUME_NO_MATCH: &str = "  ничего не найдено";

/// The `/diff` view: "Изменения, файл 2 из 5: путь".
pub(crate) const DIFF_TITLE: &str = "Изменения, файл";
pub(crate) const DIFF_OF: &str = "из";
pub(crate) const DIFF_KEYS: &str = "↑↓ файл · PgUp/PgDn прокрутка · Esc закрыть";
pub(crate) const DIFF_UNTRACKED: &str = "Новые файлы (git их не отслеживает)";
pub(crate) const DIFF_CLEAN: &str = "Изменений нет.";
pub(crate) const DIFF_CUT: &str = "… дальше diff не показан: весь - git diff";

/// `/rewind`.
pub(crate) const STATUS_REWIND_HINT: &str = "Esc ещё раз - вернуться к прежнему сообщению";
pub(crate) const REWIND_NONE: &str = "Возвращаться некуда: в этой сессии ещё нет сообщений.";
pub(crate) const REWIND_TITLE: &str = "К какому сообщению вернуться (новые сверху):";
pub(crate) const REWIND_TO: &str = "Вернуться к месту перед сообщением:";
pub(crate) const REWIND_LEAVE: &str = "Оставить эти файлы как есть";
pub(crate) const REWIND_OVERWRITE: &str = "Вернуть и их, нынешнее содержимое пропадёт";
pub(crate) const REWIND_KEYS: &str = "↑↓ - выбор, Enter - дальше, Esc - отмена";

/// Keys of the TUI for `/help` (and the README's table).
pub(crate) const KEYS: &str = "Клавиши:
  Enter                 отправить
  Enter во время хода   поставить в очередь; ↑ на пустом поле - вернуть для правки
  Esc                   прервать ход; дважды на пустом поле - вернуться к сообщению (/rewind)
  Ctrl+C                прервать ход; очистить поле; дважды за 2 с на пустом поле - выход
  Ctrl+B                команду, которая идёт сейчас, - в фон (/ps)
  Ctrl+D                выход (на пустом поле)
  Shift+Tab             режим: ask -> auto-edit -> plan -> ask
  !команда              выполнить команду самому, без вопроса; вывод увидит и модель
  Ctrl+R                поиск по истории ввода; ещё раз - раньше
  Ctrl+U                стереть от курсора до начала строки, в начале строки убрать перенос
  Ctrl+G                править сообщение в редакторе ($VISUAL, $EDITOR)
  PageUp, PageDown      прокрутить диалог на страницу
  Shift+↑, Shift+↓      прокрутить диалог на строку
  Ctrl+Home, Ctrl+End   к началу и к концу диалога
  в окне /diff          ↑↓ - файл, PgUp, PgDn, Shift+↑↓ - прокрутка, Esc - закрыть
  свои клавиши          раздел [keys] в config.toml (README)
Мышь:
  колесо                прокрутить диалог или длинную команду в окне разрешения
  выделить              скопировать текст; двойной щелчок - слово, тройной - строка
  Ctrl+C                скопировать выделенное ещё раз
  Shift+мышь            выделение самого терминала (iTerm2 - Option, macOS Terminal - Fn)";

/// `/help`: the commands, the `.workmate` commands and skills, and the keys.
pub(crate) fn help(workmate: &naparnik_core::workmate::Catalog) -> String {
    let mut out = String::from("Команды:\n");
    for command in crate::app::COMMANDS {
        out.push_str(&format!("  {:<20}  {}\n", command.name, command.about));
        if !command.note.is_empty() {
            out.push_str(&format!("  {:<20}  {}\n", "", command.note));
        }
    }
    for line in naparnik_core::workmate::help_lines(workmate) {
        out.push_str(&line);
        out.push('\n');
    }
    out.push_str(KEYS);
    out
}
/// Ctrl+B without room.
pub(crate) const BACKGROUND_FULL: &str =
    "в фоне уже предельное число команд, остановите лишнюю (/ps stop)";
/// `/finish`.
pub(crate) const AGENTS_FINISH: &str = "агенты заканчивают и отдают найденное";
pub(crate) const NO_AGENTS: &str = "сейчас нет работающих агентов";
/// Above the messages that wait for the running turn.
pub(crate) fn queue_header(n: usize) -> String {
    format!("В очереди: {n} · ↑ - править")
}
/// A command that waited for a turn which was stopped.
pub(crate) const QUEUE_COMMAND_DROPPED: &str = "команда из очереди не выполнена:";
/// `/resume` while a turn runs.
pub(crate) const BUSY: &str = "дождитесь конца ответа или прервите его (Ctrl+C)";

/// The approval dialog.
pub(crate) const APPROVAL_QUESTION: &str = "Разрешить?";
pub(crate) const APPROVAL_UNSANDBOXED: &str = "Разрешить БЕЗ песочницы (без изоляции)?";
pub(crate) const APPROVAL_CONTINUE: &str = "Продолжить ход? Сделано раундов:";
pub(crate) const SERVER_TOOL: &str = "серверный инструмент";
pub(crate) const APPROVAL_YES: &str = "Да (y)";
/// "Да, всегда для <rule> (a)".
pub(crate) const APPROVAL_ALWAYS_FOR: &str = "Да, всегда для";
/// What "всегда" covers for a server tool.
pub(crate) const APPROVAL_THIS_SESSION: &str = "в этой сессии";
pub(crate) const APPROVAL_THIS_AGENT: &str = "до конца работы этого агента";
pub(crate) const APPROVAL_NO: &str = "Нет (n)";
pub(crate) const APPROVAL_NO_COMMENT: &str = "Нет, с пояснением (Tab)";
pub(crate) const TASK_APPROVAL_HINT: &str = "Чтобы разрешить, долистайте до конца";
pub(crate) const TASK_SCROLL_HINT: &str = "Для \"Да\" листайте до конца · PgDn/PgUp";
pub(crate) const TASK_TOO_LOW: &str = "Увеличьте высоту окна. Esc — отказ";
pub(crate) const COMMAND_TOO_LOW: &str = "Увеличьте высоту окна";
pub(crate) fn task_scroll(first: usize, last: usize, total: usize) -> String {
    format!("PgDn/PgUp — листать · {first}–{last} из {total}")
}
/// Where the window of a command that does not fit is: "строки 1-10 из 40; PgDn/PgUp - ...".
pub(crate) fn approval_scroll(first: usize, last: usize, total: usize) -> String {
    format!(
        "строки {first}-{last} из {total}; PgDn/PgUp - прокрутка, ответ - когда вся команда \
         просмотрена"
    )
}
/// `keys`: those of the choices offered (`y/a/n/Tab/o`).
pub(crate) fn approval_keys(keys: &str) -> String {
    format!("↑↓ и Enter или {keys}; Esc - нет")
}
/// The question when the server tools auto-accepted in a row reached the limit.
pub(crate) const APPROVAL_DIRS: &str = "Вернуть доступ к каталогам?";
pub(crate) const APPROVAL_LIMIT: &str = "Предел серверных вызовов подряд. Следующий:";
pub(crate) const APPROVAL_LIMIT_CONTINUE: &str = "Продолжить (y)";
pub(crate) const APPROVAL_LIMIT_STOP: &str = "Остановить ход (n)";
pub(crate) const APPROVAL_LIMIT_KEYS: &str = "↑↓ и Enter или y/n; Esc - остановить ход";
/// In front of each further line of a command of several lines.
pub(crate) const APPROVAL_CONTINUATION: &str = "  ↳ ";
/// A line break inside a choice's one-line label.
pub(crate) const APPROVAL_LINE_BREAK: &str = "↵";
pub(crate) const APPROVAL_COMMENT: &str = "Пояснение:";
pub(crate) const APPROVAL_COMMENT_KEYS: &str =
    "Enter - отказать с пояснением; Esc - отказать без него";
/// Shared by the short notice and the hints under open questions.
pub(crate) const TEXT_REFUSED: &str = "текст не принят";
pub(crate) const ANSWER_FIRST: &str = "Открыт вопрос, текст не принят: сначала ответьте";
pub(crate) fn asked_refused(width: u16, dialog_burst: bool) -> String {
    match (dialog_burst, width) {
        (true, 48..) => format!("{TEXT_REFUSED} · Первое нажатие пропускается"),
        (true, _) => format!("{TEXT_REFUSED} · ответ со 2-го раза"),
        (false, 48..) => ANSWER_FIRST.to_owned(),
        (false, _) => format!("{TEXT_REFUSED} · сначала ответьте"),
    }
}
pub(crate) fn slash_refused(width: u16) -> String {
    if width >= 45 {
        format!("{TEXT_REFUSED} · нажмите Esc, затем ответьте")
    } else {
        format!("{TEXT_REFUSED} · сначала Esc")
    }
}
pub(crate) fn scroll_command(width: u16) -> &'static str {
    match width {
        60.. => "сначала долистайте команду до конца (PgDn)",
        40..=59 => "сначала листайте: PgDn",
        _ => "PgDn до конца",
    }
}
pub(crate) fn scroll_refused(width: u16) -> String {
    format!("{TEXT_REFUSED} · {}", scroll_command(width))
}
/// Only an agent task can be declined before the last page.
pub(crate) fn task_refused(dialog_burst: bool) -> String {
    let hint = if dialog_burst {
        "n, Tab со 2-го раза"
    } else {
        "повторите n или Tab"
    };
    format!("{TEXT_REFUSED} · {hint}")
}
/// The permission notice takes one row, including on a narrow screen.
pub(crate) fn approval_refused(width: u16, comment: bool, dialog_burst: bool) -> String {
    let keys = match (dialog_burst, comment, width) {
        (true, true, 80..) => "y/n — ответ, Tab — пояснение. Первое нажатие пропускается",
        (true, true, 60..=79) => "y/n, Tab — пояснение. Со второго нажатия",
        (true, true, _) => "y/n, Tab со 2-го раза",
        (true, false, 60..) => "y/n — ответ. Первое нажатие пропускается",
        (true, false, _) => "y/n со 2-го раза",
        (false, true, 80..) => "y/n — ответ, Tab — пояснение. Не сработало? Нажмите ещё раз",
        (false, true, 60..=79) => "y/n, Tab — пояснение. Не вышло? Повторите",
        (false, true, _) => "повторите y/n или Tab",
        (false, false, 60..) => "y/n — ответ. Не сработало? Нажмите ещё раз",
        (false, false, _) => "повторите y/n",
    };
    format!("{TEXT_REFUSED} · {keys}")
}
pub(crate) const COMMENT_WAIT: &str = "Сделайте паузу и нажмите Enter";
pub(crate) const COMMENT_RETRY: &str = "Проверьте текст. После паузы нажмите Enter";

/// Where the window of a plan that does not fit is.
pub(crate) fn asked_scroll(first: usize, last: usize, total: usize) -> String {
    format!("строки {first}-{last} из {total}; PgDn/PgUp - прокрутка")
}
/// `leave`: what Esc means in this question.
pub(crate) fn asked_keys(leave: &str) -> String {
    format!("↑↓ и Enter или цифра; Esc - {leave}")
}
pub(crate) const ASKED_FIELD_KEYS: &str = "Enter - отправить; Esc - назад к вариантам";
/// A big paste in the input field.
pub(crate) fn paste_label(number: u32, lines: usize) -> String {
    format!("[вставка {number}, {lines} {}]", lines_word(lines))
}
/// The same for a paste of few long lines.
pub(crate) fn long_paste_label(number: u32, chars: usize) -> String {
    let word = plural(chars, ["знак", "знака", "знаков"]);
    format!("[вставка {number}, {chars} {word}]")
}
/// Ctrl+V without a paste; `mib`: the limit.
pub(crate) fn paste_too_large(mib: usize) -> String {
    format!("Текст в буфере обмена слишком большой для вставки: он занимает больше {mib} МБ")
}
pub(crate) const PASTE_BUSY: &str =
    "Буфер обмена сейчас не читается: возможно, он занят другой программой. Вставьте ещё раз";
pub(crate) const PASTE_WITHOUT_TEXT: &str =
    "В буфере обмена нет текста. Для картинки выполните /attach --clipboard.";
pub(crate) const FILE_KEYS: &str = "← → выбор · Enter подтвердить · Esc отмена";
pub(crate) const FILE_ARROWS: &str = "← →, затем Enter";
pub(crate) const FILE_SCROLL_REFUSED: &str = "PgDn далее · Esc · текст не принят";
pub(crate) const FILE_CHOICE_REFUSED: &str = "← →, затем Enter · текст не принят";
pub(crate) const FILE_MORE: &str = "PgDn далее · PgUp назад · Esc отмена";
pub(crate) const FILE_WAIT: &str = "Проверяю вложения… Esc отменяет отправку.";
pub(crate) const FILE_PATH: &str = "Введите путь к файлу. Tab дополнит имя, Enter прикрепит файл.";
pub(crate) const FILE_TYPED: &str = "Наберите команду для вложений с клавиатуры.";
pub(crate) const JOINED_ENTER: &str =
    "Enter добавил строку. Проверьте текст и нажмите Enter ещё раз.";
pub(crate) const PATH_RETRY: &str =
    "Чтобы отправить текст, подождите полсекунды и нажмите Enter ещё раз.";
pub(crate) const NETWORK_PATH_RETRY: &str =
    "Чтобы выбрать, прикрепить ли файл, подождите полсекунды и нажмите Enter ещё раз.";
pub(crate) const COMMAND_RETRY: &str =
    "Проверьте команду. Подождите полсекунды и нажмите Enter ещё раз.";
pub(crate) const MESSAGE_RETRY: &str =
    "Проверьте сообщение. Подождите полсекунды и нажмите Enter ещё раз.";
pub(crate) const PASTE_RETRY: &str =
    "Проверьте текст. Подождите полсекунды и нажмите Enter ещё раз. Ctrl+U очистит строку.";

/// "ещё N строк" with the right plural form.
pub(crate) fn more_lines(n: usize) -> String {
    format!("… ещё {n} {}", lines_word(n))
}

fn lines_word(n: usize) -> &'static str {
    plural(n, ["строка", "строки", "строк"])
}

/// The form of a word after `n`: of one, of two to four, of the rest.
fn plural(n: usize, [one, few, many]: [&'static str; 3]) -> &'static str {
    match (n % 10, n % 100) {
        (1, r) if r != 11 => one,
        (2..=4, r) if !(12..=14).contains(&r) => few,
        _ => many,
    }
}

/// The history search (Ctrl+R).
pub(crate) const SEARCH_LABEL: &str = "Поиск в истории:";
pub(crate) const SEARCH_FAILED: &str = "не найдено";
pub(crate) const SEARCH_KEYS: &str = "Ctrl+R - раньше, Enter - взять, Esc - отмена";
/// `/mcp login` while another one waits for the browser.
pub(crate) const SIGN_IN_RUNS: &str = "вход уже идёт: закончите его в браузере или отмените (Esc)";
/// A prompt of an MCP server or a skill given up before its message was sent.
pub(crate) const COMMAND_STOPPED: &str = "команда отменена, сообщение не отправлено";
/// Ctrl+G while a turn runs.
pub(crate) const EDITOR_BUSY: &str = "редактор сейчас открыть нельзя: дождитесь конца ответа";
/// `!` without a command.
pub(crate) const SHELL_EMPTY: &str = "после ! напишите команду";

pub(crate) const THEME_TITLE: &str = "Тема оформления";
pub(crate) const THEME_KEYS: &str = "↑↓ выбор · Enter сохранить · Esc вернуть прежнюю";
pub(crate) const LIST_RETRY: &str = "Для выбора нажмите Enter после паузы";
pub(crate) const THEME_CURRENT: &str = " (сейчас)";
pub(crate) const THEME_NO_COLOR: &str = "Цвета выключены (NO_COLOR): темы выглядят одинаково.";
/// The sample of `/theme`: text, a diff of two lines, an error, a hint.
pub(crate) const THEME_SAMPLE: [&str; 5] = [
    "Обычный текст ответа",
    "+ добавленная строка",
    "- удалённая строка",
    "ошибка: команда завершилась с кодом 1",
    "подсказка: Esc прервать",
];

pub(crate) fn theme_about(name: ThemeName) -> &'static str {
    match name {
        ThemeName::Dark => "для тёмного фона",
        ThemeName::Light => "для светлого фона",
        ThemeName::Contrast => "контрастная для тёмного фона: жирные яркие цвета",
        ThemeName::Colorblind => "для дальтоников: синий и оранжевый",
    }
}

pub(crate) const CONFIG_TITLE: &str = "Настройки пользователя:";
pub(crate) const CONFIG_KEYS: &str = "↑↓ - выбор, Enter - следующее значение, Esc - закрыть";

pub(crate) fn unknown_theme(name: &str, names: &str) -> String {
    format!("Нет темы \"{name}\". Есть: {names}.")
}

pub(crate) const TRUST_CHOICES: [&str; 3] = ["Да, доверять", "Продолжить без доверия", "Выйти"];
/// The choices of `/trust` in a running session.
pub(crate) const TRUST_SESSION_CHOICES: [&str; 3] =
    ["Да, доверять", "Не доверять", "Оставить как есть"];
/// After the choice that is the saved answer.
pub(crate) const TRUST_CURRENT: &str = " (сейчас)";
pub(crate) const TRUST_KEYS: &str = "↑↓ выбор · Enter принять";
pub(crate) const TRUST_SCROLL: &str = "PgUp/PgDn текст · ↑↓ · Enter";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plural_forms() {
        assert_eq!(more_lines(1), "… ещё 1 строка");
        assert_eq!(more_lines(3), "… ещё 3 строки");
        assert_eq!(more_lines(11), "… ещё 11 строк");
        assert_eq!(more_lines(12), "… ещё 12 строк");
        assert_eq!(more_lines(21), "… ещё 21 строка");
        assert_eq!(more_lines(25), "… ещё 25 строк");
    }

    /// The line dialogue prints a hint as it is, and the terminal breaks a long row mid-word:
    /// every row of the draft hint fits a narrow window.
    #[test]
    fn the_draft_hint_fits_a_narrow_terminal() {
        let hint = DRAFT_CONTINUED.trim_end();
        assert!(hint.contains("\r\n"), "{hint}");
        for row in hint.split("\r\n") {
            assert!(row.chars().count() < 80, "{row}");
        }
    }
}
