pub(super) const FILE: &str = "файл";
pub(super) const FORMAT: &str =
    "Формат файла не поддерживается. Выберите картинку, PDF, DOCX или XLSX.";
pub(super) const COUNT: &str = "К сообщению можно прикрепить до 10 файлов.";
pub(super) const SECRET: &str = "Файл похож на секретный. Напарник не будет его загружать.";
pub(super) const DENIED: &str = "Настройки проекта запрещают чтение этого файла.";
pub(super) const CLIPBOARD: &str =
    "Не удалось получить картинку из буфера. Сохраните её в файл и выполните /attach.";
pub(super) const CANCELLED: &str = "Выбор файла отменён.";
pub(super) const NO_CONSENT: &str = "Для загрузки файлов нужно ваше согласие.";
pub(super) const CONSENT_ERROR: &str = "Не удалось проверить согласие на загрузку файлов.";

pub(super) fn unreadable(filename: &str) -> String {
    format!("Не удалось прочитать {filename}. Проверьте путь и права доступа.")
}

pub(super) fn too_large(filename: &str, size: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if size <= 25 * MB {
        return format!(
            "Файл {filename} занимает {size} байт. Вместе с заголовками запроса можно прикрепить до 25 МБ."
        );
    }
    let mb = size.div_ceil(MB);
    format!("Файл {filename} занимает {mb} МБ. Можно прикрепить до 25 МБ.")
}

pub(super) fn duplicate(filename: &str) -> String {
    format!("Этот файл уже прикреплён под именем {filename}.")
}

pub(super) fn changed(filename: &str) -> String {
    format!("Файл {filename} изменился. Выберите его заново.")
}

pub(super) fn ask(filename: &str) -> String {
    format!("Прочитать и отправить файл {filename}?")
}

pub(super) fn outside(path: &str) -> String {
    format!("Файл находится вне проекта. Прочитать и отправить {path}?")
}
