pub(super) const ALLOW: &str = "Разрешить";
pub(super) const CANCEL: &str = "Отмена";
pub(super) const STORE_ERROR: &str = "Не удалось проверить или сохранить согласие на загрузку файлов. Проверьте права доступа к файлу attachment-consent.toml.";

// Bump WARNING_VERSION when changing the terms.
const WARNING: &str = "Сервис 1С:Напарник хранит загруженные файлы бессрочно. \
    При удалении диалога файлы остаются на сервере. Удалить их через эту программу нельзя. \
    Это касается и файлов, после загрузки которых сообщение не удалось отправить. \
    Разрешить загрузку файлов для этого ключа API?";

pub(super) fn question(filename: &str, size: u64) -> String {
    let unit = match (size % 100, size % 10) {
        (12..=14, _) => "байт",
        (_, 2..=4) => "байта",
        _ => "байт",
    };
    format!("{filename} · {size} {unit}\n{WARNING}")
}
