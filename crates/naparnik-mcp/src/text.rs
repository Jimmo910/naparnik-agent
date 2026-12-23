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

// A server that is down, as the screen shows it (the model gets `model_text`).
pub(crate) const SERVER_DOWN: &str =
    "недоступен (процесс завершился или соединение закрыто); вызов не выполнен";
pub(crate) const RESTART_FAILED: &str = "не удалось перезапустить";
pub(crate) const RESTART_LIMIT: &str = "после";
pub(crate) const RESTART_LIMIT_END: &str =
    "перезапусков за сеанс больше не перезапускается (снова запустится в новом сеансе)";
pub(crate) const KILLED: &str = "программа завершается, сервер не запускается";

/// The start timeout with its seconds (a start problem and a server state).
pub(crate) fn start_timeout(secs: u64) -> String {
    format!("{START_TIMEOUT} ({secs} с)")
}
