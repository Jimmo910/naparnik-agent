use super::{Reason, Refusal};
use std::fmt;

pub(super) const FILE: &str = "(без имени)";

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = &self.filename;
        match &self.reason {
            Reason::Unsupported => write!(
                f,
                "Формат файла {name} не поддерживается. Выберите картинку, PDF, DOCX или XLSX."
            ),
            Reason::Empty => write!(f, "Файл {name} пуст."),
            Reason::Damaged => write!(f, "Файл {name} повреждён или записан не полностью."),
            Reason::Mismatch => {
                let ext = name.rsplit('.').next().unwrap_or_default();
                write!(
                    f,
                    "Содержимое файла {name} не соответствует расширению .{ext}."
                )
            }
            Reason::NotPicture => write!(
                f,
                "Файл {name} — документ. Выберите PNG, JPEG, WebP или GIF."
            ),
            Reason::TooLarge(size) => f.write_str(&too_large(name, *size)),
            Reason::Count => write!(
                f,
                "Не удалось прикрепить {name}. К сообщению можно прикрепить до 10 файлов."
            ),
            Reason::InvalidName => write!(
                f,
                "Недопустимое имя файла {name}. Переименуйте файл и выберите его заново."
            ),
            Reason::NotFile => write!(f, "{name} не является обычным файлом. Выберите файл."),
            Reason::Missing => write!(f, "Файл {name} не найден. Проверьте путь."),
            Reason::NoAccess => write!(f, "Нет прав на чтение файла {name}."),
            Reason::Unreadable => write!(f, "Не удалось прочитать файл {name}."),
            Reason::Duplicate(first) => write!(
                f,
                "У файла {name} то же содержимое, что у вложения {first}."
            ),
            Reason::Secret => write!(
                f,
                "Файл {name} похож на секретный. Напарник не будет его загружать."
            ),
            Reason::Protected => write!(
                f,
                "Файл {name} защищён от чтения. Напарник не будет его загружать."
            ),
            Reason::Denied => write!(f, "Настройки проекта запрещают чтение файла {name}."),
            Reason::NeedsApproval => write!(
                f,
                "Теперь для чтения файла {name} нужно разрешение. Выберите его заново."
            ),
            Reason::Clipboard => write!(
                f,
                "Не удалось получить картинку {name} из буфера. Сохраните её в файл и выполните /attach."
            ),
            Reason::Changed => write!(f, "Файл {name} изменился. Выберите его заново."),
            Reason::Cancelled => write!(f, "Выбор файла {name} отменён."),
            Reason::NoConsent => write!(f, "Для загрузки файла {name} нужно ваше согласие."),
            Reason::ConsentUnavailable(error) => write!(
                f,
                "Не удалось проверить согласие на загрузку файла {name}. {error}"
            ),
        }
    }
}

fn too_large(filename: &str, size: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if size <= 25 * MB {
        return format!(
            "Файл {filename} занимает {size} байт. Вместе с заголовками запроса можно прикрепить до 25 МБ."
        );
    }
    let mb = size.div_ceil(MB);
    format!("Файл {filename} занимает {mb} МБ. Можно прикрепить до 25 МБ.")
}

pub(super) fn ask(filename: &str) -> String {
    format!("Прочитать и отправить файл {filename}?")
}

pub(super) fn outside(path: &str) -> String {
    format!("Файл находится вне проекта. Прочитать и отправить {path}?")
}
