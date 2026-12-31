//! User-facing strings of this crate (Russian). Kept in one place so they can be localised later.

use std::time::Duration;

pub(crate) const KEY_EMPTY: &str = "ключ API пустой";
pub(crate) const KEY_INVALID_CHARS: &str =
    "ключ API содержит недопустимые символы (пробелы, управляющие или не-ASCII)";

pub(crate) const HTTP_ERROR: &str = "ошибка сервера";
pub(crate) const STREAM_ERROR: &str = "ошибка в потоке ответа";
pub(crate) const NETWORK_ERROR: &str = "ошибка сети";
pub(crate) const DECODE_ERROR: &str = "не удалось разобрать ответ сервера";
pub(crate) const TIMEOUT_ERROR: &str = "время ожидания истекло";
pub(crate) const NO_DETAILS: &str = "без подробностей";
pub(crate) const CANCELLED: &str = "операция отменена";
pub(crate) const FILE: &str = "файл";
pub(crate) const INVALID_FILENAME: &str = "неверное имя файла";
pub(crate) const FILE_TOO_LARGE: &str =
    "размер файла вместе с заголовками и разделителями превышает 25 МиБ";
pub(crate) const FILE_SIZE_MISMATCH: &str = "размер файла при чтении не совпал с указанным";
pub(crate) const ATTACHMENT_NEEDS_TEXT: &str = "к вложению нужен текст сообщения";

pub(crate) const TIMEOUT_CONNECT: &str = "подключение к серверу (DNS, TCP, TLS)";
pub(crate) const TIMEOUT_REQUEST: &str = "запрос";
pub(crate) const TIMEOUT_STREAM_IDLE: &str = "поток ответа молчит слишком долго";

pub(crate) const SSE_INVALID_UTF8: &str = "строка потока не в UTF-8";

pub(crate) fn sse_too_large(limit: usize) -> String {
    format!("событие в потоке ответа больше {limit} МиБ, чтение потока прекращено")
}

pub(crate) fn conversation_too_large(limit: usize) -> String {
    format!("сохранённый диалог больше {limit} МиБ, чтение диалога остановлено")
}

pub(crate) const SSE_BAD_JSON: &str = "пакет потока не разобран как JSON";

pub(crate) const BUILD_BAD_URL: &str = "неверный адрес сервера";
pub(crate) const BUILD_BAD_URL_SCHEME: &str = "нужен адрес http:// или https://";
pub(crate) const BUILD_HTTP_NOT_LOCAL: &str =
    "ключ нельзя отправлять по http: нужен https (http допустим только для localhost)";
pub(crate) const BUILD_HTTP: &str = "не удалось создать HTTP-клиент";
pub(crate) const STREAM_CUT: &str = "поток оборвался до конца сообщения ассистента";
pub(crate) const NO_ANSWER: &str = "поток ответа закрылся, а ответ модели не пришёл";
pub(crate) const STREAM_EMPTY: &str = "поток закрылся без подтверждения, что сообщение сохранено";
pub(crate) const ENCODE_ERROR: &str = "не удалось сформировать тело запроса";
pub(crate) const MISSING_FIELD: &str = "в ответе нет поля";

/// The advice for a rate-limited request (HTTP 429). [`rate_limited`] opens with it, so a caller
/// that shows the advice itself can tell that an error already carries it.
pub const RATE_LIMITED: &str = "Сервер просит отправлять запросы реже";

/// The longest wait worth naming in words: a longer one is not a wait the server meant.
const LONGEST_WAIT: Duration = Duration::from_secs(86_400);

/// [`RATE_LIMITED`] with the wait the server asked for: seconds under a minute, whole minutes
/// rounded up otherwise. A missing wait, zero, or one longer than a day gives no number.
pub fn rate_limited(wait: Option<Duration>) -> String {
    let Some(wait) = wait.filter(|wait| !wait.is_zero() && *wait <= LONGEST_WAIT) else {
        return format!("{RATE_LIMITED}; подождите и повторите позже");
    };
    let seconds = wait.as_secs();
    let (count, word) = if seconds < 60 {
        (seconds, plural(seconds, ["секунду", "секунды", "секунд"]))
    } else {
        let minutes = seconds.div_ceil(60);
        (minutes, plural(minutes, ["минуту", "минуты", "минут"]))
    };
    format!("{RATE_LIMITED}; подождите {count} {word} и повторите")
}

/// The form of a word after `n`: of one, of two to four, of the rest.
fn plural(n: u64, [one, few, many]: [&'static str; 3]) -> &'static str {
    match (n % 10, n % 100) {
        (1, r) if r != 11 => one,
        (2..=4, r) if !(12..=14).contains(&r) => few,
        _ => many,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_wait_is_in_seconds_below_a_minute_and_in_whole_minutes_above() {
        let wait = |seconds: u64| rate_limited(Some(Duration::from_secs(seconds)));
        assert_eq!(
            wait(1),
            "Сервер просит отправлять запросы реже; подождите 1 секунду и повторите"
        );
        assert_eq!(
            wait(59),
            "Сервер просит отправлять запросы реже; подождите 59 секунд и повторите"
        );
        assert_eq!(
            wait(60),
            "Сервер просит отправлять запросы реже; подождите 1 минуту и повторите"
        );
        assert_eq!(
            wait(61),
            "Сервер просит отправлять запросы реже; подождите 2 минуты и повторите"
        );
        assert_eq!(
            wait(300),
            "Сервер просит отправлять запросы реже; подождите 5 минут и повторите"
        );
    }

    #[test]
    fn a_missing_or_unreadable_wait_gives_no_number() {
        const NO_NUMBER: &str =
            "Сервер просит отправлять запросы реже; подождите и повторите позже";
        assert_eq!(rate_limited(None), NO_NUMBER);
        assert_eq!(rate_limited(Some(Duration::ZERO)), NO_NUMBER);
        assert_eq!(rate_limited(Some(Duration::from_secs(86_401))), NO_NUMBER);
        assert_eq!(rate_limited(Some(Duration::from_secs(u64::MAX))), NO_NUMBER);
    }

    #[test]
    fn minutes_take_the_form_of_their_number() {
        for (minutes, word) in [
            (1, "минуту"),
            (2, "минуты"),
            (5, "минут"),
            (11, "минут"),
            (21, "минуту"),
            (22, "минуты"),
            (25, "минут"),
        ] {
            let text = rate_limited(Some(Duration::from_secs(minutes * 60)));
            assert!(
                text.contains(&format!("подождите {minutes} {word} и повторите")),
                "{text}"
            );
        }
    }
}
