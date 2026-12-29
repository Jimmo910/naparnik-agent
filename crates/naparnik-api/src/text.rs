//! User-facing strings of this crate (Russian). Kept in one place so they can be localised later.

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
