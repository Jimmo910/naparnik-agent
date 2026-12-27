//! User-facing strings of this crate (Russian). Texts that go to the model are in
//! `model_text.rs` (English).

// Server states and start problems (status lines, warnings).
pub(crate) const SERVER: &str = "сервер MCP";
pub(crate) const STATE_DISABLED: &str = "выключен (enabled = false)";
pub(crate) const STATE_UNTRUSTED: &str =
    "не запущен: сервер из настроек проекта, а в этой сессии проекту нет доверия";
pub(crate) const STATE_TRUST_CHANGED: &str = "не запущен: сервер из настроек проекта, а файл \
     настроек проекта изменился после вашего ответа (подтвердите \
     доверие заново)";
pub(crate) const STATE_RUNNING: &str = "работает";
pub(crate) const STATE_FAILED: &str = "ошибка";
pub(crate) const STATE_CRASHED: &str = "завершился; при следующем вызове будет перезапущен";
pub(crate) const STATE_STOPPED: &str = "остановлен";
pub(crate) const STATE_DISCONNECTED: &str =
    "не подключён: подключение прервано; повторится при следующем вызове или по команде /mcp";
pub(crate) const START_FAILED: &str = "не запустился, его инструменты недоступны";
pub(crate) const STDERR_TAIL: &str = "  последние строки его stderr:";
pub(crate) const START_TIMEOUT: &str = "не ответил за отведённое время запуска";
pub(crate) const SPAWN_FAILED: &str = "не удалось запустить команду";
pub(crate) const CONNECT_FAILED: &str = "ошибка подключения";
pub(crate) const LIST_FAILED: &str = "не удалось получить список инструментов";
pub(crate) const BAD_HEADER: &str = "недопустимый заголовок HTTP";
pub(crate) const TOOLS_DROPPED: &str = "пропущено инструментов:";
pub(crate) const TOOLS_LIMIT: &str = "берутся не больше";
pub(crate) const TOOLS_LIMIT_AND: &str = "инструментов с сервера, схема инструмента не больше";
pub(crate) const TOOLS_LIMIT_END: &str = "символов";
pub(crate) const DUPLICATES_DROPPED: &str =
    "пропущены инструменты, чьи имена совпали с другими после замены недопустимых символов";
pub(crate) const DEFINITIONS_TOO_BIG: &str = "описания инструментов MCP занимают";
pub(crate) const DEFINITIONS_OVER: &str = "символов, больше";
pub(crate) const DEFINITIONS_HINT: &str = ". Они уходят в каждый запрос и занимают контекст; \
                                           оставьте нужные через tools_allow / tools_deny.";
/// A project file named in the command of a project server is not the trusted one.
pub(crate) fn file_changed(file: &str) -> String {
    format!(
        "файл проекта {file} из его команды не тот, что был при ответе о доверии, или тогда ещё \
         не закреплялся; проверьте файл и подтвердите доверие заново: /trust"
    )
}
pub(crate) const SANDBOX_OFF: &str = "для него задано sandbox = true, а песочница команд \
     выключена (sandbox.mode = \"off\")";
pub(crate) const SANDBOX_UNAVAILABLE: &str =
    "для него задано sandbox = true, а песочница команд недоступна";
pub(crate) const SANDBOX_BAD_PATH: &str = "путь программы нельзя передать песочнице";
/// The sandbox panicked while it prepared the start.
pub(crate) const SANDBOX_BROKE: &str =
    "при подготовке песочницы произошла внутренняя ошибка naparnik";
/// The `cwd` of a server is not there in its sandbox.
pub(crate) fn dir_not_visible(dir: &str) -> String {
    format!(
        "его рабочий каталог {dir} не виден в песочнице; если это не закрытое место, откройте его: readable \
         в разделе [sandbox] своих настроек, затем перезапустите naparnik"
    )
}
pub(crate) const NO_PIPES: &str = "нет каналов stdin/stdout/stderr дочернего процесса";

// Resources and prompts.
pub(crate) const NO_RESOURCE_LIST: &str = "не удалось получить список ресурсов";
pub(crate) const NO_TEMPLATE_LIST: &str = "не удалось получить список шаблонов адресов";
pub(crate) const NO_PROMPT_LIST: &str = "не удалось получить список запросов";
// Some pages of a list came, a later one did not.
pub(crate) const PART_OF_RESOURCES: &str = "список ресурсов неполный";
pub(crate) const PART_OF_TEMPLATES: &str = "список шаблонов адресов неполный";
pub(crate) const PART_OF_PROMPTS: &str = "список запросов неполный";
pub(crate) const PART_OF_TOOLS: &str = "список инструментов неполный";
/// Why it is not whole: each page came in time, all of them did not.
pub(crate) const LIST_NOT_IN_TIME: &str = "сервер не успел передать его целиком";
/// A mention of a resource of a server that has none.
pub(crate) const NO_RESOURCES: &str =
    "у этого сервера нет ресурсов или он не подключён (состояние покажет /mcp)";
/// What the refusal of a picture in a prompt is about.
pub(crate) const PROMPT_PART: &str = "часть запроса";
pub(crate) const NO_SUCH_PROMPT: &str = "у сервера нет такого запроса (список покажет /help)";
/// The prompt the user calls is not among those the server gave, but the list has no end: `why`.
pub(crate) fn prompt_not_found(server: &str, why: &str) -> String {
    format!(
        "такого запроса нет среди тех, что передал {SERVER} {server}, но и список не полон: {why}"
    )
}
/// `server` in its state `state`.
pub(crate) fn server_state(server: &str, state: &str) -> String {
    format!("{SERVER} {server} - {state}")
}
/// Whether the punctuation mark at the end of an address is a part of it only the list says.
pub(crate) const ADDRESS_UNCLEAR: &str = "список ресурсов ещё читается, и пока неизвестно, входит ли \
     знак в конце в адрес. Возьмите адрес в кавычки: @\"сервер:адрес\"";
/// The list did not come: `address` was read without the punctuation mark behind it.
pub(crate) fn address_guessed(address: &str) -> String {
    format!(
        "список ресурсов сервера неполон, поэтому знак препинания после {address} не считается частью \
         адреса. Если это часть адреса, возьмите его в кавычки: @\"сервер:адрес\""
    )
}
pub(crate) const EMPTY_PROMPT: &str = "сервер вернул пустой запрос, отправлять нечего";
/// The current list is still being read. A previous list may still show the prompt.
pub(crate) fn prompts_not_in_time(server: &str, secs: u64) -> String {
    format!(
        "список запросов ещё читается. За {secs} с {SERVER} {server} не передал его целиком. \
         Повторите команду позже"
    )
}

pub(crate) fn no_list_in(secs: u64) -> String {
    format!("сервер не ответил за {secs} с")
}
pub(crate) fn endless_list(pages: usize) -> String {
    format!("сервер не закончил его за {pages} страниц")
}
pub(crate) fn resources_cut(resources: usize, templates: usize) -> String {
    format!(
        "ресурсов слишком много: взяты первые {resources} и первые {templates} шаблонов адресов; \
         остальные доступны по адресу"
    )
}
pub(crate) fn bad_addresses(count: usize) -> String {
    format!(
        "пропущено ресурсов с недопустимым адресом: {count} (адрес слишком длинный или с невидимыми \
         символами)"
    )
}
pub(crate) fn tools_cut(most: usize) -> String {
    format!(
        "инструментов слишком много, взяты первые {most}; нужные можно выбрать через tools_allow и \
         tools_deny"
    )
}
pub(crate) fn prompts_cut(most: usize) -> String {
    format!("запросов слишком много, взяты первые {most}")
}
pub(crate) fn too_many_arguments(names: &str, most: usize) -> String {
    format!("пропущены запросы, у которых больше {most} аргументов: {names}")
}
pub(crate) fn same_prompts(count: usize) -> String {
    format!("пропущено запросов без имени или с именем, как у другого запроса: {count}")
}
pub(crate) fn server_error(server: &str, status: u16) -> String {
    format!(
        "При вызове инструмента сервера MCP {server} пришла ошибка HTTP {status}. \
         Выполнен ли вызов, неизвестно. Перед повтором проверьте результат."
    )
}
pub(crate) fn lost_reply(server: &str) -> String {
    format!(
        "Связь с сервером MCP {server} прервалась во время вызова. Выполнен ли он, неизвестно. \
         Перед повтором проверьте результат."
    )
}
pub(crate) fn no_answer(server: &str, secs: u64) -> String {
    format!("{SERVER} {server} не ответил за {secs} с, запрос отменён")
}
/// A resource or a part of a prompt that is not text.
pub(crate) fn binary(what: &str, mime: &str) -> String {
    let mime = Some(mime).filter(|mime| !mime.is_empty());
    let mime = mime.unwrap_or("тип не указан");
    format!("{what} - не текст ({mime}), а модель получает только текст")
}
pub(crate) fn attached(what: &str, chars: usize, cut: bool) -> String {
    let cut = if cut {
        ", середина пропущена: он больше предела"
    } else {
        ""
    };
    format!("Ресурс {what} приложен к сообщению, символов: {chars}{cut}")
}
pub(crate) fn not_attached(what: &str, why: &str) -> String {
    format!("ресурс {what} не приложен: {why}")
}
pub(crate) fn address_too_long(most: usize) -> String {
    format!("адрес длиннее {most} символов, сервер не спрашивали")
}
pub(crate) fn too_many_attached(most: usize, named: usize) -> String {
    format!("в сообщении названо ресурсов: {named}, приложены первые {most}")
}
/// `in_order`: no argument that can be left out stands before a required one.
pub(crate) fn prompt_usage(usage: &str, in_order: bool) -> String {
    let rule = if in_order {
        ""
    } else {
        " (если слов меньше, чем аргументов, сначала заполняются обязательные <...>)"
    };
    format!("аргументы не подходят. Использование: {usage}{rule}")
}
pub(crate) fn prompt_cut(most: usize) -> String {
    format!("текст запроса больше {most} символов, середина пропущена")
}

// The sign-in to a server (`/mcp login`, `naparnik mcp login`).
/// A server state.
pub(crate) fn needs_sign_in(server: &str) -> String {
    format!(
        "нужен вход: /mcp login {server} (или в терминале naparnik mcp login {server}, а в открытой \
         сессии потом /mcp)"
    )
}
/// Why a list was not given by a server one can sign in to.
pub(crate) fn list_wants_sign_in(server: &str) -> String {
    format!("сервер отдаёт его только после входа: /mcp login {server}")
}
/// The sign-in ended while a call ran.
pub(crate) fn signed_out(server: &str) -> String {
    format!(
        "{SERVER} {server} отключён во время вызова: вход на него закончился. Выполнен ли вызов, \
         неизвестно. Войти снова: /mcp login {server}"
    )
}
/// The sign-in could not be renewed because of `why`, which may pass.
pub(crate) fn not_renewed(server: &str, why: &str) -> String {
    format!(
        "не удалось обновить вход: {why}. Если это повторится, войдите заново: /mcp login {server}"
    )
}
/// `host`, asked about the stored sign-in before the server is, did not say anything because of `why`,
/// which may pass.
pub(crate) fn not_checked(host: &str, why: &str) -> String {
    format!("не удалось проверить сохранённый вход: {host} - {why}. Вход сохранён")
}
/// `why` there is no connection, and how the user makes it.
pub(crate) fn connect_again(why: &str) -> String {
    format!("{why}. Подключиться снова: /mcp")
}
pub(crate) fn retry_on_call(why: &str) -> String {
    format!("{why}. Напарник повторит подключение при следующем вызове или по команде /mcp")
}
pub(crate) const UNREACHABLE: &str = "нет связи";
pub(crate) const SILENT: &str = "нет ответа";
pub(crate) const UNUSABLE: &str = "ответ не подходит";
pub(crate) const AUTH_UNREACHABLE: &str = "нет связи с сервером авторизации";
pub(crate) const AUTH_SILENT: &str = "сервер авторизации не ответил вовремя";
pub(crate) const AUTH_ANSWERED: &str = "сервер авторизации ответил ошибкой:";
pub(crate) const AUTH_UNUSABLE: &str = "ответ сервера авторизации не подходит";
// Why a server that refused the program (401) cannot be signed in to.
pub(crate) const NOT_LET_IN: &str = "сервер не пустил программу (401)";
pub(crate) const NOT_LET_IN_NO_OAUTH: &str = "сервер не пустил программу (401), а вход через браузер не \
     предлагает: он не публикует сведения OAuth. Задайте верный ключ в headers";
pub(crate) const NOT_LET_IN_UNKNOWN: &str = "сервер не пустил программу (401), а узнать, можно ли войти \
     через браузер, не удалось";
pub(crate) const KEY_REFUSED: &str =
    "сервер отклонил ключ из заголовка Authorization в настройках (401)";
pub(crate) const NO_SUCH_SERVER: &str = "в настройках нет сервера MCP с таким именем";
pub(crate) const SIGN_IN_ONLY_HTTP: &str =
    "вход нужен только серверам с url, а этот запускается как процесс (command)";
pub(crate) const SIGN_IN_OWN_KEY: &str = "в его настройках задан заголовок Authorization: программа \
     отправляет его, вход через браузер не используется. Чтобы войти, уберите заголовок";
pub(crate) const SIGN_IN_NOT_ALLOWED: &str = "войти нельзя";
pub(crate) const SIGN_IN_NOWHERE: &str = "вход негде сохранить";
pub(crate) const SIGN_IN_NEEDS_HTTPS: &str = "вход возможен только по https (http - только у сервера \
     на этом же компьютере)";
pub(crate) const SIGN_IN_WITH_PASSWORD: &str = "в адресе сервера заданы имя и пароль, с ними вход через \
     браузер не используется";
pub(crate) const SIGN_IN_RUNS: &str = "вход на этот сервер уже идёт";
pub(crate) const SIGN_IN_ENDED_BY_LOGOUT: &str = "вход отменён командой logout";
/// The sign-in is stored; the connection after it was given up.
pub(crate) const CONNECT_GIVEN_UP: &str = "подключение прервано";
pub(crate) const SIGN_IN_FAILED: &str = "ошибка входа";
pub(crate) const BAD_ADDRESS: &str = "неверный адрес";
pub(crate) const NO_OAUTH: &str = "сервер не поддерживает вход через браузер: он не публикует \
     сведения OAuth. Если серверу нужен ключ, задайте его в headers";
pub(crate) const NO_PKCE: &str =
    "сервер не поддерживает защищённый вход (PKCE S256), без него войти нельзя";
pub(crate) const NEEDS_CLIENT_ID: &str = "сервер не регистрирует программы сам: получите у него \
     идентификатор клиента (client id) и задайте oauth_client_id в разделе этого сервера";
pub(crate) const NO_LISTENER: &str = "не удалось принять ответ браузера на 127.0.0.1";
pub(crate) const REFUSED: &str = "сервер не разрешил вход";
pub(crate) const ANSWER_TOO_LONG: &str = "слишком длинный ответ";
pub(crate) const ADDRESS_REFUSED: &str = "адрес из ответа сервера ведёт в закрытую сеть";
pub(crate) const TOO_MANY_REDIRECTS: &str = "слишком много перенаправлений";
pub(crate) const RECORD: &str = "файл входа";
pub(crate) const RECORD_UNREADABLE: &str = "повреждён; войдите заново";
pub(crate) const RECORD_BUSY: &str = "занят другим процессом naparnik";
/// The page in the browser. The exchange of the code is still to come.
pub(crate) const PAGE_DONE: &str = "Ответ получен, страницу можно закрыть. Чем закончился вход, \
     написано в naparnik.";
pub(crate) const PAGE_OTHER: &str = "Здесь ничего нет.";

/// An address the server names is neither `https` nor on this computer with it.
pub(crate) fn unsafe_endpoint(address: &str) -> String {
    format!("сервер назвал небезопасный адрес: {address}. Нужен https")
}

pub(crate) fn sign_in_timeout(minutes: u64) -> String {
    format!("ответа из браузера не было {minutes} мин, вход отменён")
}

// A server that is down, as the screen shows it (the model gets `model_text`).
pub(crate) const SERVER_DOWN: &str =
    "недоступен (процесс завершился или соединение закрыто); вызов не выполнен";
pub(crate) const CALL_LOST: &str = "недоступен. Связь прервалась во время вызова. \
    Выполнен ли он, неизвестно. Перед повтором проверьте результат";
pub(crate) const RESTART_FAILED: &str = "не удалось перезапустить";
pub(crate) const RESTART_LIMIT: &str = "после";
pub(crate) const RESTART_LIMIT_END: &str =
    "перезапусков за сеанс больше не перезапускается (снова запустится в новом сеансе)";
pub(crate) const KILLED: &str = "программа завершается, сервер не запускается";

/// The start timeout with its seconds (a start problem and a server state).
pub(crate) fn start_timeout(secs: u64) -> String {
    format!("{START_TIMEOUT} ({secs} с)")
}
