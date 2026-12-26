//! Messages for `naparnik logout`.

use std::path::Path;

use naparnik_core::display::sanitize;

pub(super) const LOGOUT_DONE: &str = "Ключ удалён:";
pub(super) const LOGOUT_NONE: &str = "Сохранённого ключа нет:";
pub(super) const LOGOUT_FAILED: &str = "не удалось удалить файл ключа";
pub(super) const LOGOUT_STAGING_DONE: &str = "Удалён временный файл ключа.";
pub(super) const LOGOUT_STAGING_FAILED: &str = "не удалось удалить временный файл ключа";
pub(super) const LOGOUT_ENV_STILL_SET: &str = "Переменная NAPARNIK_API_KEY всё ещё задана";

pub(super) fn logout_link(path: &Path, target: &Path) -> String {
    let path = sanitize(&path.display().to_string());
    let target = sanitize(&target.display().to_string());
    format!("Удалена ссылка {path}. Напарник не удалял файл по ссылке ({target}).")
}
