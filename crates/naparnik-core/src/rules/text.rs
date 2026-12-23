//! Screen texts of `/memory`, the rules of subdirectories and `/add-dir`.

use std::path::Path;

use crate::display::sanitize;

pub(crate) const KIND_MEMORY: &str = "личный файл проекта";

const LOADED: &str = "Правила, которые получает модель:";
const NOT_LOADED: &str = "Не загружено:";
const NONE: &str = "нет";
const BELOW: &str =
    "Правила подкаталогов добавляются, когда модель открывает файл в таком каталоге.";
const BELOW_UNTRUSTED: &str = "Правила подкаталогов не добавляются: проект не доверенный (/trust).";
const HOW: &str = "Дописать своё правило для этого проекта: /memory <текст>. Файл:";
const CUT: &str = "вошло не целиком: общий предел правил";
const CHARS: &str = "симв.";

pub(super) const NO_MEMORY: &str = "Личный файл правил недоступен: каталог проекта не найден.";

pub(crate) const CMD_MEMORY_ARGS: &str = "[текст]";
pub(crate) const CMD_MEMORY: &str = "файлы правил; с текстом - записать своё правило для проекта";
pub(crate) const CMD_ADD_DIR_ARGS: &str = "<каталог>";
pub(crate) const CMD_ADD_DIR: &str = "добавить каталог к проекту до конца сеанса";
pub(crate) const ADD_DIR_USAGE: &str = "Укажите: /add-dir <каталог>";

pub(crate) const ROOT_NOT_A_DIR: &str = "нет такого каталога";
pub(crate) const ROOT_BAD_NAME: &str = "в пути есть символы, которые нельзя записать в журнал";
pub(crate) const ROOT_IS_DRIVE: &str = "это корень диска; укажите каталог в нём";
pub(crate) const ROOT_IS_HOME: &str =
    "это домашний каталог или каталог над ним; укажите каталог внутри домашнего";
pub(crate) const ROOT_PROTECTED: &str =
    "это защищённое место: секреты, данные программы или служебный каталог";
pub(crate) const ROOT_ALREADY: &str = "этот каталог уже доступен как часть проекта";

/// The question of a resumed session.
pub(crate) const RESTORE_DIRS: &str = "В прошлый раз к проекту были добавлены каталоги. Вернуть \
     модели доступ к ним?";

fn shown(path: &Path) -> String {
    sanitize(&path.display().to_string()).replace('\n', "\\n")
}

fn list(paths: &[impl AsRef<Path>]) -> String {
    let paths: Vec<String> = paths.iter().map(|path| shown(path.as_ref())).collect();
    paths.join(", ")
}

/// A rule file without a text to send.
pub(crate) fn no_text(path: &Path) -> String {
    format!("{}: пустой или не читается", shown(path))
}

pub(super) fn cut(path: &Path, limit: usize) -> String {
    format!("{}: {CUT} {limit} {CHARS}", shown(path))
}

fn rows(rows: &[String]) -> String {
    let rows: Vec<String> = rows.iter().map(|row| format!("  {row}")).collect();
    rows.join("\n")
}

/// `/memory`.
pub(super) fn report(
    loaded: &[String],
    missing: &[String],
    trusted: bool,
    memory: Option<&Path>,
) -> String {
    let mut out = if loaded.is_empty() {
        format!("{LOADED} {NONE}")
    } else {
        format!("{LOADED}\n{}", rows(loaded))
    };
    if !missing.is_empty() {
        out.push_str(&format!("\n{NOT_LOADED}\n{}", rows(missing)));
    }
    out.push('\n');
    out.push_str(if trusted { BELOW } else { BELOW_UNTRUSTED });
    if let Some(memory) = memory {
        out.push_str(&format!("\n{HOW} {}", shown(memory)));
    }
    out
}

/// The label of the user's own file while it does not exist.
pub(super) fn new_memory(path: &Path) -> String {
    format!("{} ({KIND_MEMORY}, ещё не создан)", shown(path))
}

pub(super) fn remembered(line: &str, path: &Path) -> String {
    format!(
        "Записано правило: \"{}\"\nФайл: {}\nПодействует со следующего сообщения.",
        sanitize(line),
        shown(path)
    )
}

pub(super) fn known(line: &str, path: &Path) -> String {
    format!(
        "Такое правило уже есть: \"{}\"\nФайл: {}",
        sanitize(line),
        shown(path)
    )
}

pub(super) fn not_written(path: &Path, why: &str) -> String {
    format!("Не удалось записать правило в {}: {why}", shown(path))
}

/// Changed rule files go to the model with this message.
pub(crate) fn updated(paths: &[impl AsRef<Path>]) -> String {
    format!(
        "Правила изменились, модель получит новый текст: {}",
        list(paths)
    )
}

pub(crate) fn added_below(paths: &[impl AsRef<Path>]) -> String {
    format!("Добавлены правила каталога: {}", list(paths))
}

/// `dir` as [`crate::permissions::shown_root`] gives it.
pub(crate) fn dir_added(dir: &str) -> String {
    format!(
        "Каталог {} добавлен к проекту до конца сеанса: модель читает и правит файлы в нём по тем \
         же правилам. Его AGENTS.md, настройки и команды не загружаются.",
        sanitize(dir)
    )
}

pub(crate) fn dir_refused(dir: &Path, why: &str) -> String {
    format!("Каталог {} не добавлен: {why}", shown(dir))
}

pub(crate) fn dirs_not_restored(dirs: &str) -> String {
    format!(
        "Каталоги прошлого сеанса не добавлены, спросить некого: {}. Укажите их через --add-dir.",
        sanitize(dirs)
    )
}
