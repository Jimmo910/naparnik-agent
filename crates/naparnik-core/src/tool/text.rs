//! Texts of tool results for the screen (Russian).

pub(super) fn picture(what: &str) -> String {
    format!("read_file не читает картинки ({what}). Прикрепите файл к вопросу командой /attach.")
}
