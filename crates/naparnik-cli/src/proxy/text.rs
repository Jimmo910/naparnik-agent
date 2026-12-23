//! Screen texts of the proxy line (Russian).

pub(super) const PROXY_NONE: &str = "Прокси не задан (переменные HTTPS_PROXY и ALL_PROXY)";

pub(super) fn proxy_set(name: &str, address: &str) -> String {
    format!("Прокси: {name}={address}")
}

pub(super) fn proxy_exceptions(name: &str, hosts: &str) -> String {
    format!(" (напрямую, по {name}: {hosts})")
}
