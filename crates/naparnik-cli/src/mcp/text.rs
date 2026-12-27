//! Texts about the MCP servers (`naparnik mcp list`, `/mcp`, `doctor`, session start).

pub const MCP_NONE: &str = "Серверы MCP не настроены (раздел [mcp_servers] в config.toml).";
pub const MCP_SERVERS: &str = "Серверы MCP:";
pub const MCP_TOOLS: &str = "инструментов:";
pub const MCP_RESOURCES: &str = "ресурсов:";
pub const MCP_NOT_ALL: &str = " (взяты не все)";
pub const MCP_PROMPTS: &str = "запросов:";
pub const MCP_READING_RESOURCES: &str = "список ресурсов ещё читается";
pub const MCP_READING_PROMPTS: &str = "список запросов ещё читается";
pub fn prompt_hidden(name: &str) -> String {
    format!("Запрос /{name} скрыт: так же называется ваша команда или навык.")
}
// `/mcp resources`.
pub const MCP_TEMPLATE: &str = "шаблон адреса";
pub const MCP_NO_RESOURCES: &str = "У подключённых серверов MCP нет ресурсов.";
pub const MCP_RESOURCES_HINT: &str = "Приложить ресурс к сообщению: @сервер:адрес";
pub const MCP_RESOURCES_CUT: &str = "у сервера есть и другие ресурсы, они доступны по адресу";
pub const MCP_NONE_LISTED: &str =
    "в списке сервера ресурсов нет; если адрес известен, ресурс можно приложить по нему";
pub const MCP_NOT_LISTED: &str = "сервер не отдал список, причину покажет /mcp; если адрес известен, \
     ресурс можно приложить по нему";
pub const MCP_LIST_READING: &str = "список ещё читается, повторите команду позже";
pub fn more_resources(rest: usize) -> String {
    format!("и ещё {rest}; больше строк покажет /mcp resources <сервер>")
}
pub fn no_resources_of(server: &str) -> String {
    format!("у сервера {server} нет ресурсов или он не подключён; состояние покажет /mcp")
}
pub const MCP_SHORTENED: &str = "имя слишком длинное для API, модель получает короткое:";
pub const MCP_DEFINITIONS: &str = "Описания инструментов MCP, символов:";
pub const MCP_DEFINITIONS_TOO_BIG: &str = "Внимание: описания инструментов MCP больше";
pub const MCP_DEFINITIONS_TOO_BIG_HINT: &str = "символов. Они уходят в каждый запрос и занимают \
     контекст; оставьте нужные через tools_allow / tools_deny.";
/// The address of a sign-in. `opened`: a browser was started with it.
pub fn sign_in_address(server: &str, address: &str, opened: bool) -> String {
    let what = if opened {
        "Открываю в браузере страницу входа на сервер"
    } else {
        "Откройте в браузере страницу входа на сервер"
    };
    format!(
        "{what} {server}:\n{address}\nПосле входа браузер вернётся на адрес 127.0.0.1 этого \
         компьютера. На другом компьютере страницу можно открыть, только если этот адрес ведёт сюда \
         (например, через проброс порта ssh -L)."
    )
}
pub const SIGN_IN_WAITS: &str = "Жду ответа из браузера до 5 минут. Отменить: Ctrl+C.";
pub const SIGN_IN_CANCELLED: &str = "вход отменён";
pub fn signed_in(server: &str, tools: usize) -> String {
    format!("Вход на сервер {server} выполнен, инструментов: {tools}")
}
/// The server did not start after it.
pub fn signed_in_not_connected(server: &str, why: &str) -> String {
    format!("Вы вошли на сервер {server}, вход сохранён, но подключиться не удалось: {why}")
}
/// Before the address, when it is the second one of a sign-in.
pub const SIGN_IN_AGAIN: &str = "Сервер больше не знает прежнюю регистрацию naparnik. Программа \
     зарегистрировалась заново, войдите ещё раз.";
/// In a running session.
pub const SIGNED_IN_SESSION: &str = "Модель получит их со следующим сообщением.";
pub const LOGOUT_WAITING: &str =
    "Жду выхода с сервера MCP до 10 секунд. Ctrl+C прервёт ожидание и закроет программу.";
pub fn logout_unconfirmed(server: &str) -> String {
    if let Ok(name) = naparnik_core::config::McpServerName::try_from(server.to_owned()) {
        format!(
            "Выход с сервера {name} не подтверждён. Повторите команду naparnik mcp logout {name}"
        )
    } else {
        format!(
            "Выход с сервера {} не подтверждён.",
            naparnik_core::display::sanitize(server)
        )
    }
}
pub fn signed_out(server: &str) -> String {
    format!(
        "Вход на сервер {server} удалён с этого компьютера. Сам сервер об этом не знает: если нужно, \
         отзовите доступ в его настройках."
    )
}
/// Another program has removed the sign-in, the session still used it.
pub fn signed_out_before(server: &str) -> String {
    format!(
        "Сохранённый вход на сервер {server} уже был удалён, например командой logout в терминале. \
         Теперь и эта сессия отключена от сервера."
    )
}
pub fn not_signed_in(server: &str) -> String {
    format!("Сохранённого входа на сервер {server} нет")
}
/// While the session waits for its MCP servers.
pub fn mcp_starting(names: &str) -> String {
    format!("Запускаю серверы MCP: {names}…")
}
/// The start of the servers waits for the sandbox of Windows.
pub const MCP_WAITS_FOR_RIGHTS: &str = "Серверы MCP ждут: песочница Windows раздаёт права на файлы. \
     В большом каталоге первый раз это занимает время";
