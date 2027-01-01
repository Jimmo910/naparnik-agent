//! User-facing strings of the `naparnik` binary (Russian). Kept in one place so they can be
//! localised later.

mod rate_limit;

use naparnik_core::display::AsWritten;

pub(crate) use rate_limit::plural;

pub const ABOUT: &str = "Naparnik Agent - агент в терминале";
pub const ARG_BASE_URL: &str = "Адрес сервера API (также NAPARNIK_BASE_URL)";
pub const CMD_BUDGET: &str = "Показать лимиты ключа";
pub const ARG_BUDGET_JSON: &str = "Вывести лимиты и метку аккаунта одним объектом JSON";
pub const CMD_LOGIN: &str = "Сохранить ключ API (читается из stdin или вводится с маской)";
pub const CMD_LOGOUT: &str = "Удалить сохранённый ключ API";
pub const CMD_DOCTOR: &str = "Проверить настройки, ключ и доступность сервера";
pub const CMD_EXEC: &str = "Выполнить одну задачу без интерфейса и выйти";
pub const CMD_MCP: &str = "Серверы MCP из настроек";
pub const CMD_MCP_LIST: &str = "Запустить серверы MCP и показать их состояние и число инструментов";
pub const CMD_MCP_LOGIN: &str = "Войти на сервер MCP через браузер (OAuth)";
pub const CMD_MCP_LOGOUT: &str = "Удалить сохранённый вход на сервер MCP";
pub const VALUE_SERVER: &str = "СЕРВЕР";
pub const ARG_MCP_SERVER: &str = "Имя сервера из раздела [mcp_servers.<имя>] настроек";
pub const ARG_NO_BROWSER: &str = "Не открывать браузер, только показать адрес";
pub const CMD_SANDBOX: &str = "Песочница команд";
pub const CMD_SANDBOX_CLEAN: &str =
    "Windows: убрать права доступа, которые песочница добавила каталогам";
pub const ARG_SANDBOX_CLEAN: &str = "Только этот каталог (по умолчанию все)";
pub const CMD_PROJECT_INFO: &str = "Показать признаки проекта 1С в текущем каталоге";
pub const CMD_ACP: &str =
    "Сервер Agent Client Protocol (stdin/stdout) для редакторов, например Zed";
pub const CMD_COMPLETIONS: &str =
    "Напечатать скрипт автодополнения команд и параметров для оболочки (как подключить - в README)";
pub const VALUE_SHELL: &str = "ОБОЛОЧКА";
pub const ARG_COMPLETIONS_SHELL: &str = "Оболочка, для которой нужен скрипт";
pub const PROJECT_INFO_DUMP: &str = "1С: найдены признаки выгрузки Конфигуратора";
pub const PROJECT_INFO_EDT: &str = "1С: найдены признаки проекта EDT";
pub const PROJECT_INFO_MIXED: &str = "1С: найдены признаки и выгрузки Конфигуратора, и проекта EDT";
pub const PROJECT_INFO_NONE: &str =
    "1С: признаки выгрузки Конфигуратора или проекта EDT не найдены";
pub const ARG_WORKMATE_WORKSPACE: &str = "Каталог рабочей области, в котором лежит .workmate \
     плагина Напарника для EDT (также NAPARNIK_WORKMATE_WORKSPACE, [workmate] workspace)";
pub const VALUE_DIR: &str = "КАТАЛОГ";
pub const VALUE_SESSION: &str = "СЕССИЯ";
pub const VALUE_PARAMS: &str = "ключ=значение;...";
pub const ARG_SKILL: &str = "Навык из .workmate, .agents или .claude (skills/<ID>/SKILL.md): его текст уходит перед задачей";
pub const ARG_PARAMS: &str = "Значения ${имя} навыка: \"ключ=значение;ключ=значение\"";
pub const ARG_PROMPT: &str =
    "Текст задачи или \"-\" для чтения из stdin. С --attach текст можно опустить";
pub const VALUE_FILE: &str = "ФАЙЛ";
pub const ARG_OUTPUT_SCHEMA: &str = "Ответ по JSON Schema из файла (подмножество, см. README). \
    В stdout идёт одна строка JSON, а с --json ответ приходит в поле structured события turn_completed. \
    Если ответ не подошёл и после двух исправлений, код возврата 4";
pub const OUTPUT_SCHEMA_ONLY_EXEC: &str =
    "--output-schema есть только у exec: naparnik exec --output-schema ФАЙЛ \"задача\"";
pub const CMD_SESSIONS: &str = "Показать сохранённые сессии (новые сверху)";
pub const CMD_SESSIONS_DELETE: &str = "Удалить сессию: журнал, файлы сессии и диалог на сервере";
pub const CMD_SESSIONS_ARCHIVE: &str =
    "Убрать сессию в архив: её нет в списках, и по сроку она не удаляется";
pub const CMD_SESSIONS_UNARCHIVE: &str = "Вернуть сессию из архива";
pub const ARG_SESSIONS_ARCHIVED: &str = "Показать сессии из архива";
pub const ARG_SESSIONS_YES: &str = "Не спрашивать подтверждения";
pub const ARG_SESSION_PREFIX: &str =
    "Идентификатор сессии или его начало, если по нему она одна (см. naparnik sessions)";
pub const CMD_RESUME: &str =
    "Продолжить сохранённую сессию (без идентификатора - последнюю в этом проекте)";
pub const ARG_SESSION_ID: &str = "Идентификатор сессии (см. naparnik sessions)";
pub const ARG_CONTINUE: &str = "Продолжить последнюю сессию этого проекта";
pub const CONTINUE_ONLY_DIALOGUE: &str = "--continue действует только без подкоманды. Чтобы продолжить \
    последнюю сессию, запустите naparnik --continue. Для одной задачи укажите сессию в команде \
    naparnik exec --resume ИД \"задача\" (ИД покажет naparnik sessions)";
pub const ARG_EXEC_RESUME: &str = "Продолжить сохранённую сессию (см. naparnik sessions)";
pub const ARG_NO_SESSION: &str = "Не писать журнал сессии. При выходе Напарник просит сервер удалить \
    диалог, если им не пользуется другая сессия. Удаление не гарантировано";
pub const ARG_IGNORE_BUDGET: &str =
    "Не останавливаться у порога лимитов ключа (budget.stop_percent)";
pub const ARG_EPHEMERAL: &str = "Сохранить журнал сессии. При выходе Напарник просит сервер удалить \
    диалог, если им не пользуется другая сессия. Удаление не гарантировано";

pub const ERROR: &str = "Ошибка";
pub const WARNING: &str = "Предупреждение";

pub const KEY_REJECTED: &str = "Сервер не принял ключ API";
pub const LOGIN_HINT: &str = "Проверьте ключ (portal.1c.ru, раздел \"Ключи доступа\") и \
     сохраните его заново: naparnik login";
pub const BUDGET_EXCEEDED_HINT: &str =
    "Лимит ключа исчерпан. Посмотреть лимиты и время сброса: naparnik budget";
pub const NO_TARIFF: &str = "У ключа нет активной опции";
pub const NO_TARIFF_HINT: &str = "Проверьте тариф сервиса 1С:Напарник на code.1c.ai/tokens.";
pub const ACCESS_DENIED_HINT: &str = "Доступ запрещён: проверьте ключ и тариф (code.1c.ai/tokens). \
     Если диалог начат с другим ключом, начните новый";
pub const SERVER_ERROR_HINT: &str = "Ошибка на стороне сервера Напарника; повторите позже";
pub const NOT_FOUND_HINT: &str = "Диалог не найден на сервере (возможно, удалён)";
pub const CONFLICT_HINT: &str = "Генерация в этом диалоге уже идёт; подождите и повторите";
pub const NETWORK_HINT: &str = "Проверьте подключение к сети и адрес сервера";

pub const BUDGET_TITLE: &str = "Лимиты ключа:";
pub const ACCOUNT: &str = "Аккаунт";
pub const BUDGET_5H: &str = "за 5 часов";
pub const BUDGET_WEEK: &str = "за неделю";
pub const BUDGET_RESETS: &str = "сброс";
pub const BUDGET_NO_RESET: &str = "сброс не назначен";
pub const BUDGET_UNKNOWN: &str = "нет данных";

pub const LOGIN_PROMPT: &str = "Ключ API: ";
pub const ONBOARDING_GREETING: &str = "Добро пожаловать в Напарник!\n\
     Это независимый клиент сервиса 1С:Напарник, а не продукт фирмы \"1С\".\n\
     Запросы и код уходят на серверы сервиса и могут использоваться для обучения его моделей.\n\
     Ключ API личный: не передавайте его другим.";
pub const ONBOARDING_COMMAND: &str = "Введите /login для входа или /exit для выхода:";
pub const ONBOARDING_PROVIDER: &str = "Выберите 1 (1С:Напарник) или нажмите Enter для отмены:";
pub const ONBOARDING_URL: &str = "Страница ключей:";
pub const ONBOARDING_OPEN_FAILED: &str = "Не удалось открыть браузер. Откройте ссылку вручную.";
pub const ONBOARDING_PROMPT_HINT: &str = "Вставьте ключ из браузера и нажмите Enter.";
pub const LOGIN_READ_FAILED: &str = "не удалось прочитать ключ";
pub const LOGIN_SAVED: &str = "Ключ сохранён:";
pub const LOGIN_SAVE_FAILED: &str = "не удалось сохранить ключ в";
pub const LOGIN_ENV_OVERRIDES: &str =
    "Задана переменная NAPARNIK_API_KEY - пока она задана, используется она, а не сохранённый ключ";
pub const LOGIN_SETTING_OVERRIDES: &str =
    "В настройках указан api_key_file - используется он, а не сохранённый ключ:";
pub const LOGIN_CHECK_HINT: &str = "Проверить ключ: naparnik doctor";

// The start without the key in the environment (`keypipe.rs`).
/// macOS: the restart without `NAPARNIK_API_KEY` failed; the key stays in the variable.
pub const KEY_RESTART_FAILED: &str = "не удалось перезапустить naparnik без переменной \
     NAPARNIK_API_KEY";
pub const KEY_ENV_READABLE_MACOS: &str = "команда в песочнице может прочитать окружение процесса \
     naparnik, а с ним и ключ; надёжнее сохранить ключ командой naparnik login и убрать переменную";
pub const KEY_ENV_READABLE_LINUX: &str = "команда без песочницы может прочитать окружение \
     процесса naparnik, а с ним и ключ; надёжнее сохранить ключ командой naparnik login и убрать \
     переменную";
/// The restart marker is set, but no key came through its descriptor.
pub const KEY_PIPE_FAILED: &str =
    "задана переменная NAPARNIK_KEY_FD, но ключ из её дескриптора не получен";

pub const DOCTOR_BSL_SERVER: &str = "BSL Language Server";
pub const DOCTOR_JAVA: &str = "Java";
pub const DOCTOR_NOT_IN_PATH: &str = "нет в PATH";
pub const DOCTOR_JAR_DIR: &str = "/путь/к";
pub const DOCTOR_BSL_BLOCK: &str = "Проверка BSL после правки: блок для config.toml \
     (серверу нужна Java 21; в Windows с настоящим сервером не проверялся)";
pub const DOCTOR_CONFIG_DIR: &str = "Каталог настроек";
pub const DOCTOR_USER_FILE: &str = "Настройки пользователя";
pub const DOCTOR_PROJECT_FILE: &str = "Настройки проекта";
pub const DOCTOR_EXISTS: &str = "есть";
pub const DOCTOR_ABSENT: &str = "нет";
pub const DOCTOR_SERVER: &str = "Сервер";
pub const DOCTOR_MODE: &str = "Режим";
pub const DOCTOR_RETENTION: &str = "Очистка сессий может пропустить старые диалоги.";
pub const DOCTOR_KEY: &str = "Ключ";
pub const DOCTOR_KEY_FOUND: &str = "найден";
pub const DOCTOR_KEY_NOT_FOUND: &str = "не найден";
pub const DOCTOR_REACHABLE: &str = "Связь с сервером";
pub const DOCTOR_OK: &str = "есть";
pub const DOCTOR_SKIPPED: &str = "не проверялась (нет ключа)";
pub const DOCTOR_PROBLEMS: &str = "Есть проблемы, см. выше";
pub const DOCTOR_ALL_GOOD: &str = "Всё в порядке";
pub const ARG_DOCTOR_OFFLINE: &str =
    "Только локальные проверки, без сети и запуска проверочных процессов";
pub const DOCTOR_LOCAL_GOOD: &str =
    "Локальные проверки завершены; доступность сервера не проверена";
pub const DOCTOR_OFFLINE_SERVER: &str = "Связь с сервером и лимиты: пропущено (--offline)";
pub const DOCTOR_OFFLINE_MCP: &str = "MCP: пропущено (--offline)";
pub const DOCTOR_OFFLINE_SANDBOX: &str = "Песочница команд: пропущено (--offline)";

pub const EXEC_DELETE_FAILED: &str = "не удалось удалить диалог";
pub const EXEC_DELETE_TIMEOUT: &str = "сервер не ответил за отведённое время";
pub const ENGINE_GONE: &str = "движок агента завершился раньше времени";
pub const INTERRUPTED: &str = "Прервано";

// Arguments of `exec` and the dialogue.
pub const ARG_NO_TUI: &str = "Построчный диалог вместо терминального интерфейса";
pub const ARG_MODE: &str =
    "Режим разрешений: plan, ask, auto-edit, full-auto (по умолчанию из настроек)";
pub const ARG_CWD: &str = "Рабочий каталог (и проект) для запуска";
pub const ARG_ADD_DIR: &str =
    "Добавить каталог к проекту на этот сеанс (можно указать несколько раз)";
pub const VALUE_NAME: &str = "ИМЯ";
pub const ARG_WORKTREE: &str = "Работать в отдельной копии репозитория (git worktree) на ветке naparnik/ИМЯ; то же имя продолжает в той же копии";
pub const BAD_WORKTREE_NAME: &str = "имя копии: латинские буквы, цифры, -, _ и точка, до 64 знаков; после --worktree без имени не должно стоять задачи";
pub const WORKTREE_NAME_IS_COMMAND: &str = "это имя команды, а не копии; параметр без имени ставьте после команды, например naparnik resume --worktree";
pub const ADD_DIR_FAILED: &str = "Каталог --add-dir не добавлен";
pub const ARG_TRUST_PROJECT: &str = "Доверять настройкам проекта на один запуск";
pub const ARG_YOLO: &str = "Включить full-auto без обычных подтверждений. Сохраняются правила deny и ask, защита настроек проекта и вопрос о доверии.";
/// `--yolo` with `--mode` other than `full-auto`.
pub const YOLO_MODE_CONFLICT: &str = "--yolo действует только в режиме full-auto: уберите --mode \
     или укажите --mode full-auto";
/// The start warning while confirmations are off.
pub const YOLO_WARNING: &str = "Подтверждения отключены (--yolo). Программа может выполнить \
     опасную команду без вопроса. Правила deny и ask действуют. Запуск Напарника \
     по команде модели требует разового разрешения, кроме случаев, когда первый \
     аргумент — --version, --help или doctor. Разрешение нужно и для изменения \
     метки дочерней команды. Команды с полным именем файла согласия на загрузку \
     программа отклоняет. В режиме exec --yolo она также отклоняет команды, которые \
     требуют подтверждения, и по завершении хода возвращает код 2.";
pub const HOME_ROOT_WARNING: &str = "Корень проекта - домашний каталог (или каталог выше \
     него): команды и правки могут менять файлы во всём домашнем каталоге; песочница закрывает от \
     записи только профили оболочек, автозапуск, ~/.gitconfig, ~/.config/git, ~/.ssh, настройки \
     cargo, редакторов и tmux, пакеты Python пользователя и каталоги программ ~/bin, ~/.local/bin, \
     ~/.cargo/bin. Лучше запускать naparnik в каталоге проекта";
pub const ARG_MAX_ROUNDS: &str = "Предел раундов инструментов за один ход";
pub const ARG_JSON: &str = "Выводить события в stdout построчно в JSON";
pub const ARG_SESSIONS_JSON: &str = "Вывести список сессий одним массивом JSON";
pub const BAD_MODE: &str = "нужно одно из: plan, ask, auto-edit, full-auto";
pub const CWD_NOT_A_DIR: &str = "рабочий каталог не найден";

// Rendering of events (stderr unless noted).
pub const TOOL_OK: &str = "ok";
pub const TOOL_ERROR: &str = "ошибка";
pub const TOOL_TIMEOUT: &str = "превышено время";
pub const TOOL_REJECTED: &str = "отклонено";
pub const TOOL_ACCEPTED: &str = "разрешён, выполняется на сервере";
pub const SERVER_TOOL_RUNNING: &str = "выполняется на сервере:";
pub const FINAL_TEXT_DIFFERS: &str = "итоговый текст отличается от показанного:";
pub const INCOMPLETE_DIFF: &str = "Сравнение показано не полностью.";
pub const HISTORY_UNREADABLE_RECORDS: &str = "Часть записей журнала не удалось прочитать. \
     Модель может помнить меньше, чем показано в истории.";
pub const PLAN: &str = "План:";
pub const COMPACTED: &str = "Диалог сжат";
pub const USAGE: &str = "Токены: запрос";
pub const USAGE_COMPLETION: &str = "ответ";
pub const USAGE_CONTEXT: &str = "контекст";
pub const USAGE_CONTEXT_OF: &str = "из";
pub const USAGE_LIMITS: &str = "лимиты: 5 ч";
pub const USAGE_LIMITS_WEEK: &str = "неделя";
pub const STATUS: &str = "Состояние: контекст";
pub const STATUS_5H: &str = "5 ч";
pub const STATUS_WEEK: &str = "неделя";
pub const STATUS_MODE: &str = "режим";
pub const STATUS_UNKNOWN: &str = "?";
pub const BUDGET_RESET_NOTE: &str = "Лимиты ключа:";

// The dialogue (REPL).
pub use naparnik_tui::terminal::line::REPL_PROMPT;
pub const REPL_CONTINUATION: &str = ". ";
pub const REPL_GREETING: &str =
    "Напарник (независимый клиент, не продукт фирмы \"1С\"). Каталог проекта:";
pub const REPL_GREETING_MODE: &str = "режим";
pub const STARTUP_PROVIDER: &str = "сервис: 1С:Напарник";
pub const REPL_GREETING_HINT: &str = "/help - команды, Ctrl+D или Ctrl+C дважды - выход.";
pub const REPL_HELP_TITLE: &str = "Команды:";
pub const REPL_HELP_TAIL: &str = "Строка, оканчивающаяся на \\, продолжается на следующей. Ctrl+C прерывает ход; \
     Ctrl+D или Ctrl+C дважды - выход.\n\
     Если есть черновик, Esc прерывает ход, когда Напарник просит разрешения или модель задаёт вопрос.\n\
     Если черновик пуст, нажмите Ctrl+C, чтобы прервать ход.\n\
     Строка, начинающаяся с !, - ваша команда: выполняется без вопроса, вывод увидит и модель.";

/// `/help` of the line dialogue: the shared command table ([`naparnik_core::slash::COMMANDS`])
/// with the arguments, the commands and skills of `.workmate`, then [`REPL_HELP_TAIL`].
pub fn repl_help(workmate: &naparnik_core::workmate::Catalog) -> String {
    let mut out = format!("{REPL_HELP_TITLE}\n");
    for command in naparnik_core::slash::COMMANDS {
        let usage = if command.args.is_empty() {
            command.name.to_owned()
        } else {
            format!("{} {}", command.name, command.args)
        };
        out.push_str(&format!("  {usage:<21} {}\n", command.about));
        if !command.note.is_empty() {
            out.push_str(&format!("  {:<21} {}\n", "", command.note));
        }
    }
    for line in naparnik_core::workmate::help_lines(workmate) {
        out.push_str(&line);
        out.push('\n');
    }
    out.push_str(REPL_HELP_TAIL);
    out
}

#[cfg(test)]
#[test]
fn the_command_marker_warning_explains_when_to_act() {
    let warning = naparnik_tools::command::Activity::warning();
    assert!(warning.contains("вложени"));
    assert!(warning.contains("ничего делать не нужно"));
    assert!(warning.contains("песочниц"));
    #[cfg(target_os = "macos")]
    assert!(warning.contains("0700"));
}

#[cfg(test)]
#[test]
fn repl_help_explains_escape_at_both_kinds_of_question() {
    let help = repl_help(&naparnik_core::workmate::Catalog::default());
    assert!(help.contains("Если есть черновик, Esc прерывает ход"));
    assert!(help.contains("когда Напарник просит разрешения или модель задаёт вопрос"));
    assert!(help.contains("Если черновик пуст, нажмите Ctrl+C"));
}

#[cfg(test)]
#[test]
fn repl_help_marks_tui_only_commands() {
    let help = repl_help(&naparnik_core::workmate::Catalog::default());
    for name in ["/find", "/mouse", "/finish"] {
        assert!(
            help.lines().any(|line| {
                line.split_whitespace().next() == Some(name) && line.contains("TUI")
            }),
            "missing TUI label for {name}"
        );
    }
}

pub const REPL_CTRL_C_HINT: &str =
    "Чтобы выйти, нажмите Ctrl+C ещё раз в течение 2 секунд (или Ctrl+D, /quit).";
/// Before a warning about a `.workmate` command or skill.
pub const WORKMATE_WARNING: &str = "Предупреждение:";
pub const REPL_SHELL_EMPTY: &str = "После ! напишите команду.";
pub const REPL_UNKNOWN_COMMAND: &str = "Неизвестная команда (см. /help):";
pub const REPL_MODE_USAGE: &str = "Укажите режим: /mode plan | ask | auto-edit | full-auto";
pub const REPL_MODE_SET: &str = "Режим:";
pub const REPL_NEW: &str = "Начат новый диалог.";
pub const REPL_TOOLS: &str = "Инструменты агента:";
pub const REPL_SERVER_TOOLS: &str = "Серверные инструменты без вопросов:";
pub const REPL_NONE: &str = "нет";
pub const APPROVAL_NEEDED: &str = "Нужно разрешение";
pub const APPROVAL_SERVER_TOOL: &str = "серверный инструмент";
pub const APPROVAL_CONTINUE: &str = "Продолжить ход?";
/// Before the summary of the call that hit the in-a-row limit of server tools.
pub const APPROVAL_LIMIT: &str = "Предел серверных инструментов подряд, следующий вызов:";
pub const APPROVAL_LIMIT_PROMPT: &str = "[y] продолжить  [n] остановить ход: ";
/// After an approval preview cut short: how many of its lines are not shown.
pub fn approval_preview_cut(n: usize) -> String {
    format!("… ещё строк: {n}")
}
pub const APPROVAL_PROMPT: &str = "Разрешить? [y] да  [a] всегда  [n] нет: ";
/// Before the rule "always" saves for a call that names files.
pub const APPROVAL_ALWAYS_FOR: &str = "Да, всегда для";
pub const APPROVAL_AGENT_SERVER_TOOL: &str =
    "Да, разрешить инструмент до конца работы этого агента";
/// Without "always".
pub const APPROVAL_PROMPT_ONCE: &str = "Разрешить? [y] да  [n] нет: ";
pub const APPROVAL_UNSANDBOXED: &str = "запуск без песочницы:";
pub const APPROVAL_UNSANDBOXED_PROMPT: &str = "Запустить без изоляции? [y] да  [n] нет: ";
pub const APPROVAL_COMMENT: &str = "Комментарий для модели (Enter - без комментария): ";
/// The prompt under a question of the model.
pub const ASKED_PROMPT: &str = "Номер ответа: ";
/// An answer that came with the question: it was typed before the question could be read.
pub const ANSWER_TOO_SOON: &str = "Ответ введён раньше, чем появился вопрос. Ответьте ещё раз.";
pub const ANSWER_MANUALLY: &str = "Наберите ответ вручную.";
pub const PASTE_SAVED: &str = "Текст сохранён в черновике. Наберите ответ вручную.";
/// The next answer needs a separate line after a pause.
pub const ANSWER_AFTER_TEXT: &str =
    "Подождите около двух секунд. Наберите ответ ещё раз и нажмите Enter.";
/// Lines typed while a turn runs.
pub const QUEUED: &str = "в очереди:";
pub const QUEUE_SENT: &str = "передано модели:";
pub const QUEUE_NOT_SENT: &str = "Из очереди не отправлено:";
pub const TYPEAHEAD_DROPPED: &str =
    "Строки, введённые до вопроса, не считаются ответом; отброшено:";
pub fn rule_saved(rule: &str) -> String {
    let clean = naparnik_core::display::sanitize(rule);
    let mut chars = clean
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c });
    let mut short = chars.by_ref().take(36).collect::<String>();
    if chars.next().is_some() {
        short.push('…');
    }
    format!("Для этого проекта сохранено правило {short}")
}
pub const TRUST_QUESTION: &str = "[y] Да, доверять  [n] Продолжить без доверия  [q] Выйти: ";
pub const TRUST_HEADER: &str = "Доверять настройкам этого каталога?";
pub const TRUST_EXPLAIN: &str = "С доверием проект может расширять разрешения, запускать серверы MCP, проверки после правок и хуки, а также включает свои навыки. Без доверия ограничения сохраняются.";
pub const TRUST_FILE: &str = "Файл настроек";
pub const TRUST_OPTIONS: &str = "Изменить со следующего запуска — /trust yes или /trust no.";
pub const TRUST_RESTART: &str =
    "Решение сохранено. Перезапустите Напарник, чтобы применить его. Текущая сессия не изменилась.";
pub const TRUST_NOT_SAVED: &str = "Не удалось сохранить ответ \"Продолжить без доверия\". \
    Напарник продолжит работу без доверия к проекту. При следующем запуске вопрос появится снова.";
pub const TRUST_SESSION: &str = "В этой сессии";
pub const TRUST_RACE: &str = "Настройки изменились. Проверьте их заново.";
pub const TRUST_IGNORED: &str = "расширение разрешений:";
pub const TRUST_SERVER: &str = "запуск сервера MCP";
pub const TRUST_CHECK: &str = "проверка после правок:";
pub const TRUST_HOOK: &str = "хук:";
pub const TRUST_SKILLS: &str = "навыки проекта:";

/// `exec --skill X --params ...` for a skill of the format Agent Skills.
pub fn skill_takes_no_params(id: &str) -> String {
    let id = naparnik_core::display::sanitize(id);
    format!(
        "Навык {id} не отправлен: у навыков Agent Skills нет параметров, --params не нужен. \
         Напишите всё в тексте задания: naparnik exec --skill {id} \"текст\""
    )
}
pub fn trust_files_changed(files: &str) -> String {
    format!("Изменились после вашего ответа или ещё не закреплены файлы: {files}")
}
pub fn trust_servers_stopped(servers: &str) -> String {
    format!("Из-за них не запускаются серверы MCP: {servers}")
}
pub fn trust_more(n: usize) -> String {
    format!("… и ещё {n}")
}
/// The project file differs from the one trusted; `sections`: its top-level keys that changed,
/// already sanitized (empty: only comments or layout).
pub fn trust_changed(sections: &str) -> String {
    let what = if sections.is_empty() {
        "изменились источник, комментарии или оформление".to_owned()
    } else {
        format!("изменились разделы: {sections}")
    };
    format!(
        "Настройки проекта изменились после вашего ответа ({what}). \
         Выберите заново."
    )
}
pub const TRUST_UNPINNED: &str = "Каталог добавлен в доверенные прежней версией naparnik, которая \
     не запоминала содержимое файла настроек: подтвердите доверие ещё раз.";
pub const SESSION_SAVED: &str = "Сессия:";
pub const JOURNAL_OFF: &str = "журнал сессии не ведётся";
pub const SESSION_NOT_FOUND: &str = "сессия не найдена:";
/// "режим сеанса <saved> шире разрешённого настройками, используется <mode>".
pub const SESSION_MODE_WIDER: &str = "режим сеанса";
pub const RESUMED_PLAN: &str = "Сессия продолжается в режиме plan. Для выхода введите /mode ask.";
pub const SESSION_OTHER_SERVER: &str = "сессия записана для другого сервера:";
pub const SESSION_OTHER_SERVER_NOW: &str = "текущий сервер";
pub const SESSION_OTHER_SERVER_HINT: &str = "чтобы продолжить её, укажите --base-url";
pub const SESSION_MODE_WIDER_USED: &str = "шире разрешённого настройками, используется";
pub const NO_SESSIONS_FOR_PROJECT: &str = "нет сессии, которую можно продолжить, в проекте";
pub const SESSIONS_NONE: &str = "Сохранённых сессий нет.";
pub const SESSIONS_ARCHIVE_NONE: &str = "Сессий в архиве нет.";
pub const REMOVAL_WAITING: &str = "Жду окончания удаления сессии, не дольше 10 секунд…";
pub const REMOVAL_UNCONFIRMED: &str =
    "Удаление не подтверждено, повторите: naparnik sessions delete";
pub const SESSIONS_HEADER: [&str; 5] = [
    "Сессия",
    "Начата",
    "Ходов",
    "Проект",
    "Название или первое сообщение",
];
/// In place of the name of a session whose first message the lists do not read.
pub const SESSION_LONG_START: &str = "(первое сообщение слишком длинное)";
pub const RECAP_TITLE: &str = "Продолжение сессии";
pub const RECAP_USER: &str = "Вы:";
pub const RECAP_ASSISTANT: &str = "Напарник:";
pub const RECAP_EMPTY: &str = "(сообщений нет)";
/// "ходов: N" in a line of the TUI's `/resume` list.
pub const RESUME_TURNS: &str = "ходов:";
/// `/rewind`.
pub const REWIND_NO_JOURNAL: &str = "журнал сессии не ведётся, поэтому вернуться нельзя";
pub const REWIND_GONE: &str = "этого сообщения в разговоре больше нет";
pub const REWIND_CHANGED_FILES: &str = "изменено файлов:";
pub const REWIND_NONE: &str = "Возвращаться некуда: в этой сессии ещё нет сообщений.";
pub const REWIND_TITLE: &str = "К какому сообщению вернуться (новые сверху):";
pub const REWIND_WHAT: &str = "Что вернуть к месту перед этим сообщением:";
pub const REWIND_NUMBER: &str = "Номер (Enter - отмена): ";
pub const REWIND_OVERWRITE: &str = "Вернуть и эти файлы, нынешнее содержимое пропадёт? [y] да  [n] нет, оставить \
     (Enter - отмена): ";
pub const REWIND_CANCELLED: &str = "Отменено, ничего не изменено.";
pub const REPL_RESUME_NONE: &str = "Других сессий в этом проекте нет.";
pub const REPL_RESUME_TITLE: &str = "Сессии этого проекта (новые сверху):";
pub const REPL_RESUME_PROMPT: &str = "Номер сессии (Enter - отмена): ";
pub const REPL_RESUME_BAD_NUMBER: &str = "Нет сессии с таким номером:";
pub const REPL_RESUME_REMOVED: &str =
    "Эта сессия устарела и сейчас удаляется (sessions.keep_days); выберите другую.";
pub const REPL_RESUME_FAILED: &str = "не удалось открыть сессию";
pub const REPL_FORK_INTERRUPTED: &str =
    "Копирование может завершиться позже. Проверьте список веток в /resume.";
/// Before each line about the 1C roots in `naparnik doctor`.
pub const ONEC_STATUS: &str = "1С:";
pub const PROJECT_TRUSTED: &str = "доверенный";
pub const PROJECT_NOT_TRUSTED: &str = "не доверенный";
pub const GIT_MISE: &str = "Напарник не смог выбрать git, установленный через mise. Поставьте каталог \
     с нужной версией git перед каталогом shims в PATH.";
/// The cause in [`git_untrusted`].
pub const GIT_OTHER_OWNER: &str =
    "git не доверяет репозиторию: его каталог принадлежит другому пользователю";
/// Ends with a command, so nothing follows it in the same line. `directory`: as in
/// [`naparnik_tools::git_dirs::Refusal::Untrusted`].
pub fn git_untrusted(directory: &std::path::Path) -> String {
    let directory = crate::copy::text::quoted(directory);
    format!(
        "{GIT_OTHER_OWNER}. {}Если вы доверяете этому каталогу, выполните команду \
         git config --global --add safe.directory {}",
        directory.note, directory.word
    )
}
pub const REPL_DIFF_NOT_GIT: &str =
    "Каталог проекта не в репозитории git: /diff показывать нечего.";
/// Seconds, after a number.
pub const SECONDS_SHORT: &str = "с";
pub const INCLUDE_TIMEOUT: &str = "Напарник не успел проверить подключённые файлы настроек git за";
pub const BAD_RULES: &str = "ошибка в правилах разрешений";
pub const BAD_CHECKS: &str = "ошибка в настройках [[checks]]";

// Hooks (`/hooks`, `doctor`).
pub const HOOKS_NONE: &str = "Хуки не настроены (раздел [[hooks]] в config.toml).";
pub const HOOKS: &str = "Хуки:";
pub const HOOK_ACTIVE: &str = "работает";
pub const HOOK_UNTRUSTED: &str = "не запускается: хук из настроек проекта, а доверия к проекту нет";
/// `guards`: the hook refuses its calls until the trust is confirmed.
pub fn hook_file_changed(file: &str, guards: bool) -> String {
    let calls = if guards {
        " (его вызовы запрещены, on_error = \"deny\")"
    } else {
        ""
    };
    format!(
        "не запускается{calls}: файл {file} изменился после ответа о доверии, подтвердите его \
         заново: /trust"
    )
}

// MCP servers (more in `mcp/text.rs`) and hooks: where they are defined; the session start.
pub const MCP_SOURCE_USER: &str = "настройки пользователя";
pub const MCP_SOURCE_PROJECT: &str = "настройки проекта";
pub const MCP_START_FAILED: &str = "не удалось запустить серверы MCP";

// `naparnik sandbox clean`.
#[cfg(not(windows))]
pub const SANDBOX_CLEAN_ONLY_WINDOWS: &str =
    "Убирать нечего: права доступа к файлам меняет только песочница Windows";
#[cfg(windows)]
pub const SANDBOX_CLEAN_NOTHING: &str = "Убирать нечего: песочница не добавляла прав каталогам";
#[cfg(windows)]
pub const SANDBOX_CLEAN_NO_PATH: &str = "не удалось открыть каталог";
#[cfg(windows)]
pub fn sandbox_cleaned(path: &std::path::Path, changed: usize) -> String {
    if changed == 0 {
        format!("{}: прав песочницы нет", path.display())
    } else {
        format!("{}: права песочницы убраны", path.display())
    }
}
#[cfg(windows)]
pub fn sandbox_clean_failed(path: &std::path::Path, why: &str, count: usize) -> String {
    let more = if count > 1 {
        format!(" (и ещё {})", count - 1)
    } else {
        String::new()
    };
    format!(
        "не удалось проверить или изменить {}: {why}{more}. Права и метки песочницы там могли остаться",
        path.display()
    )
}
#[cfg(windows)]
pub fn sandbox_clean_missing(path: &std::path::Path) -> String {
    format!(
        "{}: каталога нет. Если вы его переименовали или перенесли, права и метки песочницы остались на нём: \
         naparnik sandbox clean НОВЫЙ_ПУТЬ",
        path.display()
    )
}

pub(crate) const RESEARCH_MODAL: &str =
    "Сначала завершите диалог подтверждения, затем введите /research в основном приглашении.";

/// Why a selection was not copied ([`crate::clipboard`]).
pub const NO_CLIPBOARD: &str = "нет программы буфера обмена (wl-copy, xclip, xsel)";
pub const TOO_LONG_FOR_TERMINAL: &str = "текст слишком длинный для терминала";

#[test]
fn personal_rule_notice_is_a_single_short_line() {
    let note = rule_saved(&format!("run_command(echo ok\n{})", "x".repeat(200)));
    assert!(note.contains("run_command"));
    assert!(!note.contains('\n'));
    assert!(note.chars().count() < 80);
}

/// `/export`, `/copy`.
pub const NO_JOURNAL: &str = "журнал сессии не ведётся";
pub const EXPORTED: &str = "Разговор сохранён:";
pub const EXPORT_EXISTS: &str = "файл уже есть, он не перезаписывается:";
pub const EXPORT_SECRET: &str = "это путь к секретам, запись туда запрещена:";
pub const EXPORT_FAILED: &str = "не удалось сохранить разговор в";
pub const COPY_NO_ANSWER: &str = "копировать нечего: ответов ещё не было";
pub const COPY_NO_CODE: &str = "копировать нечего: в ответах нет блоков кода";
pub const COPY_DONE: &str = "Скопировано.";
pub const COPY_TERMINAL: &str = "Передано в буфер обмена терминала (OSC 52).";
pub const COPY_FAILED: &str = "Не скопировано";

/// What became of the invisible characters ([`text_warning`]).
pub const KEPT_COPIED: &str = "скопированы";
pub const KEPT_SAVED: &str = "сохранены";

/// After `/copy` and `/export`, one line: the invisible characters the text has and the control
/// characters taken out of it; `None` when there are neither.
pub fn text_warning(written: &AsWritten, kept: &str) -> Option<String> {
    let (invisible, removed) = (&written.invisible, &written.removed);
    let invisible = (!invisible.is_empty()).then(|| {
        let (count, codes) = (invisible.len(), codes(invisible));
        format!("В тексте есть невидимые знаки ({count}): {codes}. Они {kept} как есть.")
    });
    let removed = (!removed.is_empty()).then(|| {
        let (count, codes) = (removed.len(), codes(removed));
        format!("Удалены управляющие знаки и последовательности ({count}): {codes}.")
    });
    let parts: Vec<String> = invisible.into_iter().chain(removed).collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The first three different characters of `found` as their codes.
fn codes(found: &[char]) -> String {
    const SHOWN: usize = 3;
    let mut different: Vec<char> = Vec::new();
    for &c in found {
        if different.len() <= SHOWN && !different.contains(&c) {
            different.push(c);
        }
    }
    let shown = different.iter().take(SHOWN);
    let shown: Vec<String> = shown.map(|&c| format!("U+{:04X}", u32::from(c))).collect();
    let more = if different.len() > SHOWN {
        " и другие"
    } else {
        ""
    };
    format!("{}{more}", shown.join(", "))
}

/// After the lines of `/diff` that the line dialogue does not print.
pub fn diff_cut(n: usize) -> String {
    format!("… ещё строк: {n}; весь diff покажет git diff")
}

/// Before the names of the untracked files of `/diff`.
pub const DIFF_UNTRACKED: &str = "Новые файлы (git их не отслеживает):";
