//! What `exec --output-schema` shows.

use std::fmt::Write as _;
use std::path::Path;

use super::schema::{Mismatch, Reason};

pub(super) const SCHEMA_TOO_LARGE: &str = "файл схемы больше 64 КиБ";
pub(super) const SCHEMA_NOT_UTF8: &str = "файл схемы не в UTF-8";
pub(super) const ROOT_NOT_OBJECT: &str = "в корне схемы нужно \"type\": \"object\"";

/// The start of every error of the schema file.
pub(super) fn schema_file(path: &Path) -> String {
    format!("схема ответа {}", path.display())
}

pub(super) fn unknown_word(word: &str, place: &str) -> String {
    format!("незнакомое слово схемы \"{word}\" (место {place})")
}

pub(super) fn bad_value(word: &str, place: &str) -> String {
    format!("неверное значение \"{word}\" (место {place})")
}

pub(super) fn not_schema(place: &str) -> String {
    format!("нужна схема - объект JSON (место {place})")
}

pub(super) fn defs_below_root(place: &str) -> String {
    format!("\"$defs\" допустимо только в корне схемы (место {place})")
}

pub(super) fn bad_ref(place: &str) -> String {
    format!("\"$ref\" поддерживается только вида \"#/$defs/имя\" (место {place})")
}

pub(super) fn no_def(name: &str, place: &str) -> String {
    format!("в \"$defs\" нет \"{name}\" (место {place})")
}

pub(super) fn ref_circle(name: &str, place: &str) -> String {
    format!("ссылки \"$ref\" замкнуты в круг на \"{name}\" (место {place})")
}

pub(super) fn too_deep(limit: usize, place: &str) -> String {
    format!("схема вложена глубже {limit} уровней (место {place})")
}

pub(super) fn too_large(place: &str) -> String {
    format!("схема с раскрытыми \"$ref\" слишком велика (место {place})")
}

/// Before the request number `number` of `of` to repair the answer.
pub(super) fn repairing(number: u32, of: u32, errors: &[Mismatch]) -> String {
    format!(
        "Ответ не подходит под схему, повторный запрос {number} из {of}:{}",
        list(errors)
    )
}

/// No request is left after `attempts` answers.
pub(super) fn failed(attempts: u32, errors: &[Mismatch]) -> String {
    format!(
        "Ответ не подходит под схему после {attempts} попыток:{}",
        list(errors)
    )
}

pub(super) fn budget_stop(percent: f64) -> String {
    format!("Повторный запрос не отправлен: лимит ключа достиг порога {percent} %")
}

fn list(errors: &[Mismatch]) -> String {
    let mut list = String::new();
    for e in errors {
        // Writing to a `String` cannot fail.
        let _ = write!(list, "\n  {}: {}", e.path, reason(&e.reason));
    }
    list
}

fn reason(reason: &Reason) -> String {
    match reason {
        Reason::NotJson => {
            "ответ - не одно значение JSON и не единственный блок ```json".to_owned()
        }
        Reason::RepeatedKey(name) => format!("ключ \"{name}\" повторяется в одном объекте"),
        Reason::Type { wanted, found } => format!("нужен тип {wanted}, а здесь {found}"),
        Reason::Missing(name) => format!("нет обязательного поля \"{name}\""),
        Reason::Extra => "лишнее поле".to_owned(),
        Reason::NotListed => "значения нет в enum".to_owned(),
        Reason::NotConst => "значение не равно const".to_owned(),
        Reason::MinItems(n) => format!("элементов меньше {n}"),
        Reason::MaxItems(n) => format!("элементов больше {n}"),
        Reason::MinLength(n) => format!("строка короче {n}"),
        Reason::MaxLength(n) => format!("строка длиннее {n}"),
        Reason::Minimum(n) => format!("число меньше {n}"),
        Reason::Maximum(n) => format!("число больше {n}"),
        Reason::NoVariant => "не подходит ни под один вариант anyOf".to_owned(),
    }
}
