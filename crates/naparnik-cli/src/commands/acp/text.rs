//! Screen texts of `naparnik acp` (Russian): what the editor shows and what goes to stderr.

use naparnik_core::config::PermissionMode;

pub(super) const TERMINAL_HINT: &str = "Это сервер ACP для редакторов: он ждёт сообщений протокола в stdin. \
     Подключите его в настройках редактора, а для работы в терминале запустите naparnik. Выход: Ctrl+C.";

pub(super) const NOT_JSON: &str = "сообщение не разобрано: это не JSON";
pub(super) const TOO_LONG: &str = "сообщение слишком длинное";
pub(super) const NOT_A_MESSAGE: &str = "это не сообщение JSON-RPC 2.0";
pub(super) const NOT_INITIALIZED: &str = "сначала нужен запрос initialize";
pub(super) const UNKNOWN_METHOD: &str = "метод не поддерживается:";
pub(super) const BAD_VERSION: &str = "нужна версия протокола: protocolVersion, целое число";
pub(super) const BAD_CWD: &str = "cwd: нужен полный путь к существующему каталогу";
pub(super) const NO_AUTH_METHODS: &str =
    "вход через редактор не поддерживается: выполните naparnik login в терминале";
pub(super) const UNKNOWN_SESSION: &str = "такой сессии нет";
pub(super) const NO_PAST_SESSION: &str = "в этом каталоге нет такой сессии";
pub(super) const LOAD_CANCELLED: &str = "сессию закрыли во время загрузки";
pub(super) const BAD_CURSOR: &str =
    "cursor: список сессий отдаётся целиком, продолжения у него нет";
pub(super) const HISTORY_CUT: &str = "Беседа длинная, её начало здесь не показано.";
pub(super) const RESUMED_PLAN: &str =
    "Сессия продолжается в режиме plan. Для выхода выберите режим ask в редакторе.";
pub(super) const NEW_CONVERSATION: &str = "Начат новый диалог.";
/// Behind a turn the user stopped or an answer that was cut, in the history.
pub(super) const STOPPED: &str = "Прервано.";
pub(super) const CALL_UNKNOWN: &str = "Результат вызова неизвестен.";
/// Behind an answer taken from the saved conversation after a cut, in the history.
pub(super) const PERHAPS_CUT: &str = "Связь оборвалась, ответ может быть неполным.";
/// The title of a call that presents a plan.
pub(super) const PLAN: &str = "План от модели";
pub(super) const NO_ATTACHMENTS: &str =
    "Эта команда не принимает вложения: отправьте её отдельным сообщением.";
/// What a `.workmate` command or a skill takes.
pub(super) const ARGUMENTS: &str = "аргументы";
pub(super) const BUSY: &str = "предыдущий запрос этой сессии ещё выполняется";
pub(super) const EMPTY_PROMPT: &str = "пустой запрос";
pub(super) const BAD_CONTENT: &str =
    "Нужен текст, ссылка, изображение или ресурс с текстом либо файлом.";
pub(super) const TOO_MANY: &str = "К вопросу можно прикрепить до 10 файлов.";
pub(super) const BAD_DATA: &str = "Не удалось прочитать вложение. Проверьте данные base64.";
pub(super) const BAD_URI: &str = "Проверьте адрес вложения. Укажите имя файла или локальный путь.";
pub(super) const BAD_TYPE: &str =
    "Проверьте тип и расширение вложения. Подходят PNG, JPEG, WebP, GIF, PDF, DOCX и XLSX.";
pub(super) const UPLOAD: &str = "Разрешить загрузку файлов для этого ключа API?";
pub(super) const OUTSIDE: &str = "Файл вне проекта. Разрешить его отправку один раз?";
pub(super) const ASK_FILE: &str = "Разрешить отправку файла один раз?";
pub(super) const DECLINED: &str = "Загрузка отменена. Вопрос не отправлен.";
pub(super) const ALLOW_KEY: &str = "Разрешить для этого ключа API";
pub(super) const ALLOW_FILE: &str = "Разрешить один раз";
pub(super) const CANCEL_UPLOAD: &str = "Отмена";

pub(super) const OUTPUT_LOST: &str = "клиент не принимает сообщения, соединение считается закрытым";
pub(super) const HIDDEN_CHARS: &str = "Внимание: в тексте правки есть невидимые или управляющие символы \
     (например, смены направления письма), в показанном diff их может быть не видно.";

pub(super) fn special_spaces(spaces: impl IntoIterator<Item = char>) -> String {
    let codes = spaces
        .into_iter()
        .map(|c| format!("U+{:04X}", u32::from(c)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("В сравнении есть особые пробелы ({codes}).")
}

pub(super) fn file_closed(name: &str) -> String {
    format!("Файл закрыт как секретный, его содержимое модели не отправлено: {name}")
}

/// `name`: with the slash.
pub(super) fn only_in_terminal(name: &str) -> String {
    format!("Команда {name} работает только в терминале.")
}

/// `/mcp login`: the sign-in is not made from the editor.
pub(super) fn sign_in(server: &str) -> String {
    format!(
        "Войти отсюда нельзя. Выполните в терминале naparnik mcp login {server}, затем здесь /mcp: сервер \
         подключится."
    )
}

pub(super) const NOT_TRUSTED: &str = "Проект не отмечен как доверенный: разрешения из его настроек, хуки, проверки, \
     агенты и серверы MCP не действуют. Чтобы решить, доверять ли ему, один раз запустите naparnik \
     в каталоге проекта в терминале, затем начните здесь новую сессию.";

pub(super) const YES: &str = "Да";
pub(super) const YES_CONTINUE: &str = "Продолжить";
pub(super) const YES_UNSANDBOXED: &str = "Да, запустить без песочницы";
pub(super) const ALWAYS: &str = "Да, всегда";
pub(super) const ALWAYS_SERVER_TOOL: &str = "Да, этот инструмент до конца сессии";
pub(super) const NO: &str = "Нет";
pub(super) const NO_STOP: &str = "Остановить";

pub(super) fn bad_mode(offered: &[PermissionMode]) -> String {
    let names: Vec<&str> = offered.iter().map(|mode| mode.as_str()).collect();
    format!("такого режима здесь нет, доступны: {}", names.join(", "))
}

pub(super) fn servers_ignored(count: usize) -> String {
    format!(
        "Серверы MCP от редактора не запускаются (их {count}): опишите нужные в настройках Напарника"
    )
}

pub(super) fn mode_name(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Plan => "Только чтение (plan)",
        PermissionMode::Ask => "С вопросами (ask)",
        PermissionMode::AutoEdit => "Правки без вопросов (auto-edit)",
        PermissionMode::FullAuto => "Правки и команды без вопросов (full-auto)",
    }
}
