use std::fmt;
use std::sync::Arc;

use super::{CheckedAttachment, ConsentError, FILE, LOCK, RECOVERY};

pub(super) const ALLOW: &str = "Разрешить";
pub(super) const CANCEL: &str = "Отмена";

impl fmt::Display for ConsentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongKey => f.write_str(
                "Ключ API для загрузки не совпадает с ключом, для которого запрошено согласие.",
            ),
            Self::Locked | Self::WithdrawalLocked => {
                let name = if *self == Self::Locked {
                    LOCK
                } else {
                    RECOVERY
                };
                write!(
                    f,
                    "Файл {name} занят. Повторите попытку через несколько секунд."
                )
            }
            Self::Damaged => write!(
                f,
                "Файл {FILE} повреждён или создан другой версией программы. Удалите его и ответьте на вопрос заново."
            ),
            Self::Access(name) => write!(f, "Не хватает прав доступа к файлу {name}."),
            Self::NotPrivate(name) => write!(
                f,
                "Файл {name} доступен другим пользователям. Оставьте доступ только себе."
            ),
            Self::NotFile(name) => write!(
                f,
                "Для согласия нужен обычный файл {name}. В каталоге настроек под этим именем найдена ссылка или другой объект. Переименуйте его и повторите команду."
            ),
            Self::Io(name) => write!(f, "Не удалось прочитать или сохранить файл {name}."),
        }
    }
}

// Bump WARNING_VERSION when changing the terms.
const WARNING: &str = "Сервис 1С:Напарник хранит загруженные файлы бессрочно. \
    При удалении диалога файлы остаются на сервере. Удалить их через эту программу нельзя. \
    Это касается и файлов, после загрузки которых сообщение не удалось отправить. \
    Разрешить загрузку файлов для этого ключа API?";

pub(super) fn question(files: &[Arc<CheckedAttachment>]) -> String {
    let mut text = String::new();
    for file in files {
        let size = file.size_bytes();
        text.push_str(&format!("{} · {size} {}\n", file.filename(), unit(size)));
    }
    text.push_str(WARNING);
    text
}

fn unit(size: u64) -> &'static str {
    match (size % 100, size % 10) {
        (12..=14, _) => "байт",
        (_, 2..=4) => "байта",
        _ => "байт",
    }
}
