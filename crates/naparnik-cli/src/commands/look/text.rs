//! Screen texts of `/theme` outside the TUI's own screen.

use std::path::Path;

pub(super) fn saved(theme: &str, file: &Path) -> String {
    format!("тема сохранена: {theme} ({})", file.display())
}

pub(super) fn not_saved(error: &str) -> String {
    format!("тема не сохранена, файл настроек не изменён: {error}")
}

pub(super) fn listed(names: &str, current: &str) -> String {
    format!(
        "Темы: {names}. Сейчас: {current}. Сменить: /theme <имя>. \
         Цвета темы видны в полноэкранном интерфейсе."
    )
}

pub(super) fn unknown(name: &str, names: &str) -> String {
    format!("Нет темы \"{name}\". Есть: {names}.")
}
