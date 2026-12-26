//! Warnings shared by the approval dialogs.

pub fn warning(count: usize) -> String {
    format!("Скрыто фрагментов правки: {count}")
}

pub const HIDDEN: &str = "В пропуске есть невидимые или управляющие символы";
