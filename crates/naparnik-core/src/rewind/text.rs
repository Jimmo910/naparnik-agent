//! What the user reads about `/rewind` (Russian).

pub(crate) const REWIND_BOTH: &str = "Вернуть файлы и разговор";
pub(crate) const REWIND_CONVERSATION: &str = "Вернуть только разговор";
pub(crate) const REWIND_FILES: &str = "Вернуть только файлы";
pub(crate) const REWIND_WILL_CHANGE: &str = "Файлы, которые вернутся:";
pub(crate) const REWIND_NOT_COVERED: &str =
    "Не вернутся, прежнее содержимое не сохранено (большой файл или кончилось место для копий):";
pub(crate) const REWIND_COMMANDS: &str = "Изменения, сделанные командами, не возвращаются.";
pub(crate) const REWIND_CONFLICTS: &str =
    "В этих файлах могут быть ваши правки, правки программ или команд.";
pub(crate) const REWIND_OUTSIDE: &str = "Эти файлы находятся за пределами текущего проекта.";
pub(crate) const REWIND_BUSY: &str = "вернуться к прежнему сообщению можно только после хода";
pub(crate) const REWIND_LINK: &str = "путь теперь ведёт через ссылку";
pub(crate) const REWIND_SECRET: &str = "файл с секретами";
pub(crate) const REWIND_CHANGED: &str = "файл снова изменился";
pub(crate) const REWIND_UNVERIFIED: &str = "не удалось проверить содержимое файла";
pub(crate) const REWIND_NO_COPY: &str = "нет сохранённой копии";

pub(crate) fn rewind_more(count: usize) -> String {
    format!("и ещё {count}")
}

pub(crate) fn rewind_file_failed(path: &std::path::Path, why: &str) -> String {
    format!("файл {} не возвращён: {why}", path.display())
}

const FILE_COUNT: &str = "Возвращено файлов: ";

fn conversation_note(conversation: bool) -> &'static str {
    if conversation {
        "Разговор вернулся к выбранному месту. "
    } else {
        ""
    }
}

/// The end of a rewind: `files` put back, `conversation` gone back.
pub(crate) fn rewound(files: usize, conversation: bool) -> String {
    format!("{}{FILE_COUNT}{files}.", conversation_note(conversation))
}

pub(super) fn is_rewound(message: &str, conversation: bool) -> bool {
    message
        .strip_prefix(conversation_note(conversation))
        .and_then(|line| line.strip_prefix(FILE_COUNT))
        .and_then(|count| count.strip_suffix('.'))
        .is_some_and(|count| count.parse::<usize>().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Event;
    use crate::rewind::Choice;

    #[test]
    fn only_the_final_notice_or_the_busy_warning_ends_a_rewind() {
        let busy = Event::Warning {
            message: REWIND_BUSY.into(),
        };
        let file = Event::Warning {
            message: rewind_file_failed(std::path::Path::new("one"), REWIND_CHANGED),
        };
        let other = Event::Notice {
            message: "Фоновая команда завершилась".into(),
        };
        for choice in [Choice::Both, Choice::Files, Choice::Conversation] {
            assert!(choice.is_reply(&busy));
            assert!(!choice.is_reply(&file));
            assert!(!choice.is_reply(&other));
            for count in [0, 12] {
                let done = Event::Notice {
                    message: rewound(count, choice.conversation()),
                };
                assert!(choice.is_reply(&done));
            }
        }
    }
}
