//! Screen texts about the proxy (Russian).

pub(super) const PROXY_NONE: &str = "Прокси не задан (переменные HTTPS_PROXY и ALL_PROXY)";
pub(super) const PROXY_NONE_IN_SYSTEM: &str =
    "Прокси не задан: его адреса нет ни в переменных среды, ни в системных настройках";
pub(super) const SEE_DOCTOR: &str = "Прокси в переменных HTTPS_PROXY и ALL_PROXY не задан; прокси из \
     системных настроек показывает naparnik doctor";
pub(super) const SCRIPT_NOT_USED: &str = "В системе настроен сценарий автонастройки прокси (PAC). naparnik \
     его не выполняет: если без прокси сервер недоступен, задайте адрес прокси в переменной HTTPS_PROXY";
pub(super) const DETECTION_NOT_USED: &str = "В системе включено автоматическое определение прокси (WPAD). \
     naparnik его не выполняет: если без прокси сервер недоступен, задайте адрес прокси в переменной \
     HTTPS_PROXY";
pub(super) const AUTOMATIC_UNKNOWN: &str = "Включена ли в системе автонастройка прокси (PAC, WPAD), \
     узнать не удалось. naparnik её не выполняет";
pub(super) const UNUSABLE: &str = "В системных настройках есть прокси, который naparnik использовать не \
     может: SOCKS или адрес с ошибкой. Задайте адрес прокси HTTP в переменной HTTPS_PROXY";
pub(super) const SERVER_DIRECTLY: &str = "К серверу Напарника запросы идут напрямую, без прокси";
/// In place of an address.
pub(super) const DIRECTLY: &str = "напрямую";

// Why the settings of the system could not be read: the end of `system_unread`.
#[cfg(any(target_os = "macos", all(unix, test)))]
pub(super) const TOO_SLOW: &str = "scutil не ответил вовремя";
#[cfg(any(target_os = "macos", all(unix, test)))]
pub(super) const NOT_SETTINGS: &str = "непонятный ответ scutil";
pub(super) const NOT_IN_DEBUG: &str = "отладочная сборка их не читает";

#[cfg(any(target_os = "macos", all(unix, test)))]
pub(super) fn program_failed(error: &std::io::Error) -> String {
    format!("scutil: {error}")
}

#[cfg(any(target_os = "macos", all(unix, test)))]
pub(super) fn program_ended_badly(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("scutil завершился с кодом {code}"),
        None => "scutil прерван".to_owned(),
    }
}

#[cfg(windows)]
pub(super) fn registry_failed(error: &std::io::Error) -> String {
    format!("реестр: {error}")
}

/// `proxies`: what is set, as [`variable`] and [`system`] say it.
pub(super) fn proxy(proxies: &str) -> String {
    format!("Прокси: {proxies}")
}

/// For proxies that the server of the API is not behind.
pub(super) fn proxy_of_others(proxies: &str) -> String {
    format!("Прокси для других адресов: {proxies}")
}

pub(super) fn variable(name: &str, address: &str) -> String {
    format!("{name}={address}")
}

pub(super) fn proxy_exceptions(name: &str, hosts: &str) -> String {
    format!(" (напрямую, по {name}: {hosts})")
}

/// `scheme`: that of the server's address.
pub(super) fn other_variable(scheme: &str, name: &str) -> String {
    format!(
        "Прокси для {scheme} не задан: есть переменная {name}, поэтому системные настройки не читаются"
    )
}

/// `past`: the hosts of `NO_PROXY` and those of the system.
pub(super) fn system(address: &str, past: &[String; 2]) -> String {
    let mut line = format!("{address} (из системных настроек");
    for (source, hosts) in ["NO_PROXY", "настройкам системы"].iter().zip(past) {
        if !hosts.is_empty() {
            line += &format!("; напрямую по {source}: {hosts}");
        }
    }
    line + ")"
}

pub(super) fn two_proxies(https: &str, http: &str) -> String {
    format!("https - {https}, http - {http}")
}

pub(super) fn and_more(hosts: &str, more: usize) -> String {
    format!("{hosts} и ещё {more}")
}

pub(super) fn system_at_start(host: &str) -> String {
    format!("Прокси из системных настроек: {host} (подробнее: naparnik doctor)")
}

pub(super) fn system_unread(why: &str) -> String {
    format!(
        "Системные настройки прокси прочитать не удалось ({why}), запросы идут напрямую. Если нужен прокси, \
         задайте его адрес в переменной HTTPS_PROXY"
    )
}
