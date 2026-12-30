//! Messages about the API key.

pub(super) use crate::text::{KEY_HELP, PERSIST_BUSY, READ_FAILED};

pub(super) const KEY_MISSING: &str = "ключ API не найден";
pub(super) const KEY_FILE_MISSING: &str = "файл ключа из настройки api_key_file не найден";
pub(super) const KEY_INVALID: &str = "ключ API не подходит";
pub(super) const KEY_LOGIN_HINT: &str = "проверьте ключ и сохраните его заново: `naparnik login`";
#[cfg(unix)]
pub(super) const KEY_PERMISSIONS: &str =
    "файл ключа доступен другим пользователям; выполните: chmod 600";

pub(super) const SOURCE_ENV: &str = "переменная NAPARNIK_API_KEY";
pub(super) const SOURCE_SETTINGS_FILE: &str = "файл из настройки api_key_file";
pub(super) const SOURCE_DEFAULT_FILE: &str = "файл ключа";

pub(super) fn staging_unlocked(path: &std::path::Path) -> String {
    format!(
        "Временный файл ключа {} уже существует.\nЕсли вход в другом окне не идёт, удалите этот файл вручную.",
        path.display()
    )
}
