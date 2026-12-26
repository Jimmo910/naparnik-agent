//! Warnings shared by the approval dialogs.

pub fn warning(count: usize) -> String {
    format!("Строк со скрытыми правками: {count}")
}

pub const HIDDEN: &str = "В пропуске есть невидимые или управляющие символы";
