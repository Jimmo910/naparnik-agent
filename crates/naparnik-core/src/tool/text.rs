//! Texts of tool results for the screen (Russian).

pub(super) fn picture(what: &str) -> String {
    format!(
        "Это картинка ({what}). Инструмент не читает изображения. Прикрепите файл к вопросу командой /attach."
    )
}
