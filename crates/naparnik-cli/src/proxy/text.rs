//! Screen texts about the proxy (Russian).

pub(super) const PROXY_NONE: &str = "Прокси не задан (переменные HTTPS_PROXY и ALL_PROXY)";
pub(super) const PROXY_NONE_IN_SYSTEM: &str =
    "Прокси не задан: его нет ни в переменных HTTPS_PROXY и ALL_PROXY, ни в системных настройках";
pub(super) const SEE_DOCTOR: &str = "Прокси в переменных HTTPS_PROXY и ALL_PROXY не задан; прокси из \
     системных настроек показывает naparnik doctor";
pub(super) const AUTOMATIC_NOT_USED: &str = "В системе включена автоматическая настройка прокси (сценарий \
     PAC или WPAD). naparnik её не выполняет: если без прокси сервер недоступен, задайте адрес прокси в \
     переменной HTTPS_PROXY";
pub(super) const UNUSABLE: &str = "В системных настройках есть прокси, который naparnik использовать не \
     может: SOCKS или адрес с ошибкой. Задайте адрес прокси HTTP в переменной HTTPS_PROXY";
/// In place of an address.
pub(super) const DIRECTLY: &str = "напрямую";

pub(super) fn proxy_set(name: &str, address: &str) -> String {
    format!("Прокси: {name}={address}")
}

pub(super) fn proxy_exceptions(name: &str, hosts: &str) -> String {
    format!(" (напрямую, по {name}: {hosts})")
}

pub(super) fn variable_without_https(name: &str) -> String {
    format!(
        "Прокси для https не задан: есть переменная {name}, поэтому системные настройки не читаются"
    )
}

/// `past`: the hosts of `NO_PROXY` and those of the system.
pub(super) fn system_proxy(address: &str, past: &[String; 2]) -> String {
    let mut line = format!("Прокси: {address} (из системных настроек");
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

pub(super) fn system_at_start(hosts: &str) -> String {
    format!("Прокси из системных настроек: {hosts} (подробнее: naparnik doctor)")
}
