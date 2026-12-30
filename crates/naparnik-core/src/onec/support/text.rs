//! What the user reads about vendor support.

use std::path::Path;

use super::{LockedObject, ObjectSupport, by_state, display_path, label};
use crate::permissions::shown_root;

pub(crate) fn ownership_unknown(dir: &Path, project: &Path) -> (String, String) {
    let dir = match dir.strip_prefix(project) {
        Ok(inside) => display_path(inside),
        Err(_) => label(&shown_root(dir), usize::MAX),
    };
    let model = crate::model_text::ownership_unknown(&dir);
    let user = format!(
        "Правка отклонена. Не удалось проверить объекты 1С в каталоге {dir}. \
         Чтобы отключить проверку поддержки для всех объектов, укажите support = \"off\" \
         в разделе [onec] пользовательского файла config.toml."
    );
    (model, user)
}

/// The question about an edit of `objects`, also what is shown after a "no".
pub(crate) fn vendor_lock(objects: &[LockedObject]) -> String {
    let states = by_state(objects).into_iter();
    let states = states.map(|(state, names)| {
        let what = vendor_lock_state(state, names.len() > 1);
        format!("{what}: {}", names.join(", "))
    });
    let states: Vec<String> = states.collect();
    format!(
        "{}. Правка того, что на замке, может не загрузиться в конфигурацию, а при обновлении \
         конфигурации поставщика пропадёт. Обычно такие объекты меняют через расширение",
        states.join("; ")
    )
}

fn vendor_lock_state(state: ObjectSupport, several: bool) -> &'static str {
    match state {
        ObjectSupport::Closed => {
            "конфигурация на поддержке поставщика, возможность её изменения выключена"
        }
        ObjectSupport::Unknown => {
            "файл поддержки поставщика не удалось прочитать, на замке ли объект, неизвестно"
        }
        ObjectSupport::Undescribed => {
            "описание объекта не найдено, повреждено, длиннее 16 МиБ или относится к другому \
             объекту, на замке ли объект или его части, неизвестно"
        }
        ObjectSupport::SupportFile => {
            "по этому файлу программа узнаёт, что на поддержке поставщика и на замке, его правка \
             может снять замки"
        }
        ObjectSupport::PartsLocked => {
            "в файле объекта описано и то, что на замке (например, реквизит, форма или команда), \
             затронет ли это правка, неизвестно"
        }
        _ if several => "объекты на поддержке поставщика и на замке",
        _ => "объект на поддержке поставщика и на замке",
    }
}

/// The refusal of an edit of `objects` nobody was asked about.
pub(crate) fn vendor_lock_refused(objects: &[LockedObject]) -> String {
    let mut out = vendor_lock(objects);
    if super::unsure(objects) {
        out.push_str(
            ". Разрешить такую правку можно в обычном диалоге (не в exec), ответив на вопрос. \
             Проверку поддержки целиком отключает support = \"off\" в разделе [onec] \
             пользовательского config.toml",
        );
    }
    out
}

pub(crate) fn support_unknown(file: &str) -> String {
    format!(
        "не удалось прочитать файл поддержки {file}: неизвестно, какие объекты на замке. Программа \
         спросит перед правкой любого объекта конфигурации, а в exec такую правку отклонит"
    )
}

pub(crate) fn two_support_files(one: &str, other: &str) -> String {
    format!(
        "в одном каталоге файлы поддержки двух форматов, Конфигуратора и EDT: {one} и {other}. \
         Программа проверяет правки по обоим и спрашивает, если хотя бы один не разрешает правку. \
         Удалите лишний файл, если он остался от прежней выгрузки"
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

    fn object(name: &str, state: ObjectSupport) -> LockedObject {
        LockedObject {
            key: (std::path::PathBuf::new(), super::super::ObjectId::Uuid(1)),
            name: name.to_owned(),
            state,
        }
    }

    #[test]
    fn one_object_and_several() {
        let [a, b] = ["Catalogs/A", "Catalogs/B"].map(|name| object(name, ObjectSupport::Locked));
        let one = vendor_lock(std::slice::from_ref(&a));
        assert!(one.starts_with("объект на поддержке"), "{one}");
        let two = vendor_lock(&[a.clone(), b.clone()]);
        assert!(two.starts_with("объекты на поддержке"), "{two}");
        assert!(two.contains("на замке: Catalogs/A, Catalogs/B."), "{two}");
        assert_eq!(vendor_lock_refused(&[a, b]), two);
    }

    #[test]
    fn every_state_is_told_and_an_unsure_refusal_names_the_way_out() {
        let locked = object("Catalogs/A", ObjectSupport::Locked);
        for (state, what) in [
            (ObjectSupport::Unknown, "не удалось прочитать"),
            (ObjectSupport::Undescribed, "описание объекта не найдено"),
            (ObjectSupport::PartsLocked, "то, что на замке"),
            (ObjectSupport::SupportFile, "может снять замки"),
        ] {
            let objects = [locked.clone(), object("Catalogs/B", state)];
            let asked = vendor_lock(&objects);
            let parts = ["и на замке: Catalogs/A; ", what, ": Catalogs/B."];
            for part in parts {
                assert!(asked.contains(part), "{part}: {asked}");
            }
            assert!(!asked.contains("[onec]"), "{asked}");
            let screen = vendor_lock_refused(&objects);
            let model = crate::model_text::vendor_lock(&objects);
            for refused in [screen, model] {
                assert!(refused.contains("support = \"off\""), "{refused}");
                assert!(refused.contains("[onec]"), "{refused}");
            }
        }
    }
}
