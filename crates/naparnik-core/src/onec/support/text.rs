//! What the user reads about vendor support.

use std::path::Path;

/// The question about an edit of locked objects, and its refusal.
pub(crate) fn vendor_lock(objects: &[&str], closed: bool) -> String {
    let state = if closed {
        "конфигурация на поддержке поставщика, возможность её изменения выключена"
    } else if objects.len() > 1 {
        "объекты на поддержке поставщика и на замке"
    } else {
        "объект на поддержке поставщика и на замке"
    };
    let objects = objects.join(", ");
    format!(
        "{state}: {objects}. Правка может не загрузиться в конфигурацию, а при обновлении \
         конфигурации поставщика пропадёт. Обычно такие объекты меняют через расширение"
    )
}

pub(crate) fn support_unknown(file: &Path) -> String {
    format!(
        "не удалось разобрать {}: программа не знает, какие объекты на замке, и не спросит перед \
         их правкой",
        file.display()
    )
}

pub(crate) fn support_no_owner(file: &Path) -> String {
    format!(
        "не удалось определить, к какому объекту конфигурации относится {}: поддержка поставщика \
         для него не проверена",
        file.display()
    )
}

pub(crate) const SUPPORT_ABSENT: &str = "конфигурация не на поддержке";
pub(crate) const SUPPORT_CLOSED: &str =
    "на поддержке, возможность изменения конфигурации выключена";
pub(crate) const SUPPORT_UNREADABLE: &str = "неизвестна: не удалось разобрать файл поддержки";
pub(crate) fn support_rules(locked: usize, editable: usize, removed: usize) -> String {
    format!(
        "на замке: {locked}, редактируется: {editable}, снято с поддержки: {removed} \
         (вместе с реквизитами и формами)"
    )
}
/// Why `onec.support` of a project file is ignored.
pub(crate) const PROJECT_WEAKER: &str =
    "настройка из файла проекта не применяется: проект может сделать её только строже";
/// After the state while `[onec] support = "off"`.
pub(crate) const SUPPORT_NOT_CHECKED: &str = "; правки не проверяются (onec.support = \"off\")";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_object_and_several() {
        let one = vendor_lock(&["Catalogs/A"], false);
        assert!(one.starts_with("объект на поддержке"), "{one}");
        let two = vendor_lock(&["Catalogs/A", "Catalogs/B"], false);
        assert!(two.starts_with("объекты на поддержке"), "{two}");
        assert!(two.contains("на замке: Catalogs/A, Catalogs/B."), "{two}");
    }
}
