use std::time::Duration;

use naparnik_api::{ApiError, AttachmentErrorCode};

use crate::protocol::AttachmentMeta;

pub(super) const MISSING: &str = "Не удалось проверить доступ к вложениям. Диалог сохранён.";

pub(super) fn refused_message(error: &ApiError) -> String {
    if error.attachment_code() == Some(AttachmentErrorCode::TooManyAttachments) {
        COUNT.to_owned()
    } else {
        "Сервис отклонил сообщение. Проверьте вопрос и вложения.".to_owned()
    }
}

pub(super) const BUSY: &str = "Дождитесь конца хода. Сообщение с файлами осталось в черновике.";
pub(super) const QUESTION: &str = "Напишите вопрос к файлам.";
pub(super) const COUNT: &str = "Выберите от одного до десяти файлов.";
pub(super) const UNAVAILABLE: &str = "Загрузка файлов недоступна.";
pub(super) const UNCERTAIN: &str = "Не удалось подтвердить доставку сообщения с файлами.";

pub(super) fn accepted(name: &str) -> String {
    format!("Сервис принял файл \"{name}\" и хранит его бессрочно.")
}

pub(super) fn returned(files: &[AttachmentMeta], uncertain: bool) -> String {
    let mut message = if uncertain {
        "Сервис мог уже принять сообщение. Проверьте диалог, прежде чем отправлять черновик ещё раз."
    } else {
        "Сообщение с файлами не отправлено."
    }.to_owned();
    if !files.is_empty() {
        let names: Vec<_> = files.iter().map(|f| f.filename.as_str()).collect();
        message.push_str(&format!(
            " Сервис уже принял файлы ({}) и хранит их бессрочно.",
            names.join(", ")
        ));
    }
    message
}

pub(super) fn recheck(name: &str) -> String {
    format!(
        "Не удалось подтвердить доступ к \"{name}\". Проверьте согласие на загрузку и выберите файл заново."
    )
}

pub(super) fn wait(name: &str) -> String {
    format!("Сервис обрабатывает \"{name}\" уже четыре минуты. Подождать ещё?")
}

pub(super) fn failed(name: &str) -> String {
    format!("Сервис не смог обработать \"{name}\". Уберите файл или загрузите его снова.")
}

pub(super) fn inaccessible(name: &str) -> String {
    format!(
        "Не удалось получить файл \"{name}\" на сервисе. Проверьте доступ или загрузите файл снова."
    )
}

/// The server refused the file as too frequent. `wait` is its `Retry-After` when that is a wait a
/// person can be told about ([`ApiError::retry_after`]); otherwise the text names no number.
pub(super) fn rate_limit(name: &str, wait: Option<Duration>) -> String {
    match wait {
        Some(wait) => format!(
            "Слишком много загрузок. Повторите загрузку файла \"{name}\" через {} с.",
            wait.as_secs()
        ),
        None => format!("Слишком много загрузок. Повторите загрузку файла \"{name}\" позже."),
    }
}

pub(super) fn refused(name: &str, error: &ApiError) -> String {
    match (error.attachment_code(), error.status()) {
        (Some(AttachmentErrorCode::FileTooLarge), _) | (_, Some(413)) => {
            format!("Файл \"{name}\" вместе с заголовками занимает больше 25 МиБ.")
        }
        (Some(AttachmentErrorCode::UnsupportedMediaType), _) | (_, Some(415)) => format!(
            "Сервис не поддерживает формат файла \"{name}\". Выберите картинку, PDF, DOCX или XLSX."
        ),
        (Some(AttachmentErrorCode::ProcessingFailed), _) => failed(name),
        (Some(AttachmentErrorCode::TooManyAttachments), _) => COUNT.to_owned(),
        (_, Some(403 | 404)) => inaccessible(name),
        (_, Some(429)) => rate_limit(name, error.retry_after()),
        _ => format!("Не удалось отправить \"{name}\". Попробуйте снова."),
    }
}
