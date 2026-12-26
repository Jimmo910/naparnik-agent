//! What the user reads about the reports of the service.

pub(super) const BATCH_TOO_LARGE: &str = "Не удалось отправить результаты инструментов. \
     Даже в сокращённом виде они занимают слишком много места. Перед повтором проверьте, \
     что уже изменилось.";

pub(super) const REANCHORED: &str = "сервер сообщил, что прикрепил сообщение не к тому месту \
     диалога, которое указала программа";

/// `names`: the tools of the calls, when all of them are known.
pub(super) fn calls_ignored(count: usize, names: Option<&[&str]>) -> String {
    let ignored = format!("сервер сообщил, что проигнорировал вызовы инструментов ({count})");
    match names {
        Some(names) => format!("{ignored}: {}", names.join(", ")),
        None => ignored,
    }
}
