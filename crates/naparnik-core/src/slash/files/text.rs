use crate::display::sanitize;
use crate::protocol::Event;

pub(crate) const PATH: &str = "[путь | --clipboard]";
pub(crate) const ATTACH: &str = "прикрепить файл или картинку из буфера к следующему вопросу";
pub(crate) const DETACH: &str = "убрать вложение по номеру или все вложения из черновика";
pub(crate) const LIST: &str = "показать вложения и загрузки сессии, forget — отозвать согласие";
pub const QUESTION: &str = "Добавьте вопрос к вложениям.";
pub const BUSY: &str = "Дождитесь конца ответа и отправьте вопрос с вложениями ещё раз.";
pub const ASK_PATH: &str = "Введите путь к файлу";
pub const CHECKING_PATH: &str = "Проверяю файл…";
pub const PATH_TIMEOUT: &str = "Не удалось проверить файл за 3 секунды.";
pub const PATH_UNAVAILABLE: &str = "Файл не найден или недоступен. Проверьте путь.";
pub const NOT_REGULAR: &str = "Это не обычный файл. Проверьте путь.";
pub const PATH_HINT: &str =
    "Файл не прикреплён. Проверьте путь и формат файла. Для выбора файла введите /attach.";
pub const KEEP: &str = "Оставить текстом";
pub const ADD: &str = "Прикрепить";
pub const DRAFT_SAVED: &str = "Черновик сохранён в этом диалоге.";

pub fn offer(name: &str) -> String {
    format!("Прикрепить файл {} к вопросу?", sanitize(name))
}

pub fn mark(index: usize, name: &str, bytes: u64) -> String {
    let size = match bytes {
        0..1024 => format!("{bytes} Б"),
        1024..1_048_576 => format!("{} КБ", bytes.div_ceil(1024)),
        _ => format!("{:.1} МБ", bytes as f64 / 1_048_576.0).replace('.', ","),
    };
    format!("[{}. {} · {size}]", index + 1, sanitize(name))
}

pub fn progress(event: &Event) -> Option<String> {
    let Event::AttachmentProgress {
        filename,
        index,
        total,
        sent,
        size_bytes,
        processing,
    } = event
    else {
        return None;
    };
    let name = sanitize(filename);
    if *processing {
        return Some(format!("Сервис обрабатывает {name}"));
    }
    let percent = sent
        .saturating_mul(100)
        .checked_div(*size_bytes)
        .unwrap_or(0)
        .min(100);
    Some(format!(
        "Загрузка {index} из {total} · {name} · {percent} %"
    ))
}
