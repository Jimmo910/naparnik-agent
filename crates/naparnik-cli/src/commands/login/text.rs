//! Messages for login and logout.

use std::path::Path;

use naparnik_core::display::sanitize;

pub(super) const LOGIN_UNLOCKED: &str =
    "Сохраняю ключ без блокировки. Пока идёт запись, не входите из другого окна.";
pub(super) const LOGOUT_DONE: &str = "Ключ удалён:";
pub(super) const LOGOUT_NONE: &str = "Сохранённого ключа нет:";
pub(super) const LOGOUT_FAILED: &str = "не удалось удалить файл ключа";
pub(super) const LOGOUT_STAGING_DONE: &str = "Удалён временный файл ключа.";
pub(super) const LOGOUT_STAGING_FAILED: &str = "не удалось удалить временный файл ключа";
pub(super) const LOGOUT_ENV_STILL_SET: &str = "Переменная NAPARNIK_API_KEY всё ещё задана";

pub(super) fn logout_link(path: &Path, remaining: Option<&Path>) -> String {
    let removed = format!("Удалена ссылка {}", sanitize(&path.to_string_lossy()));
    let Some(target) = remaining else {
        return removed;
    };
    format!(
        "{removed}\nФайл с ключом остался: {}\nЕсли ключ больше не нужен, удалите этот файл.",
        sanitize(&target.to_string_lossy())
    )
}
