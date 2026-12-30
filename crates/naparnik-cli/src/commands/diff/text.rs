//! What `/diff` says (Russian).

use std::path::Path;

use naparnik_core::display::sanitize;
use naparnik_tools::git_include::{MAX_DEPTH, MAX_INCLUDES, MAX_PATH_BYTES};

use crate::copy::text::settings_path;

/// How much of a name or a setting a message shows, in characters.
const SHOWN_NAME: usize = 200;

pub fn naming(message: &str, name: &str) -> String {
    let name: String = name.chars().take(SHOWN_NAME).collect();
    format!("{message} {}", sanitize(&name))
}

pub const REPL_DIFF_CLEAN: &str = "Изменений нет.";
pub const REPL_DIFF_GIT_IN_PROJECT: &str =
    "git найден внутри каталога проекта, /diff не запускает программы из проекта:";
pub const REPL_DIFF_GIT_IN_WRITE_ROOT: &str =
    "git найден в каталоге, куда могут писать команды, /diff не запускает программы оттуда:";
pub const REPL_DIFF_NO_GIT: &str = "git не найден в PATH";
pub const REPL_DIFF_RUN_FAILED: &str = "не удалось запустить git";
/// "git diff не завершил работу за 20 с".
pub const REPL_DIFF_TIMEOUT: &str = "git diff не завершил работу за";
pub const SETTINGS_TIMEOUT: &str = "Напарник не успел прочитать настройки git за";
pub const REPOSITORY_TIMEOUT: &str = "Напарник не успел проверить каталог репозитория за";
pub const UNTRACKED_TIMEOUT: &str = "Напарник не успел получить список неотслеживаемых файлов за";
pub const REPL_DIFF_FAILED: &str = "git завершился с кодом";
/// Followed by the directory git named.
pub const REPL_DIFF_FOREIGN_COMMON_DIR: &str = "/diff не запускает git без песочницы: настройки и \
     хуки этого репозитория лежат не в <проект>/.git, а в";
/// Followed by the file that is a link.
pub const REPL_DIFF_LINKED_SETTINGS: &str = "/diff не запускает git без песочницы: вместо файла с \
     настройками репозитория стоит ссылка:";
/// Followed by the file.
pub const REPL_DIFF_SHARED_SETTINGS: &str = "/diff не запускает git без песочницы: у файла с \
     настройками репозитория есть второе имя (жёсткая ссылка), и через него настройки могут измениться \
     уже после проверки. Если доверяете этим настройкам, замените файл его копией. Файл:";
/// Followed by the file, then [`REPL_DIFF_SYSTEM_ERROR`].
pub const REPL_DIFF_UNREAD_SETTINGS: &str = "/diff не запускает git без песочницы: не удалось узнать, \
     нет ли у файла с настройками репозитория второго имени (жёсткой ссылки). Файл:";
/// Followed by what the system said.
pub const REPL_DIFF_SYSTEM_ERROR: &str = "; ошибка системы:";
/// Followed by the file.
pub const REPL_DIFF_NO_WORKTREE_FILE: &str = "/diff не запускает git без песочницы: в настройках \
     репозитория включено extensions.worktreeConfig, а файла, который git тогда читает, нет, и проверить \
     его настройки нельзя. Создайте пустой файл с этим именем. Файл:";
/// Followed by the directory or file.
const REPL_DIFF_NETWORK_SETTINGS: &str = "/diff не запускает git без песочницы. Настройки репозитория \
     должны лежать на локальном диске или на том же сетевом диске, что и проект. Включите песочницу. \
     Если доверяете репозиторию, можете посмотреть изменения в терминале командой git diff. Путь:";

pub fn network_settings(path: &Path) -> String {
    let path = settings_path(&path.to_string_lossy());
    format!("{REPL_DIFF_NETWORK_SETTINGS} {path}")
}

/// Name the include as written in the settings, even when checking a directory on its path.
pub fn unknown_disk(path: &Path, include: Option<&str>) -> String {
    let file = include
        .map(|name| format!("Подключён файл {} (include). ", settings_path(name)))
        .unwrap_or_default();
    let path = settings_path(&path.to_string_lossy());
    format!(
        "/diff не запускает git без песочницы. {file}При проверке настроек git не удалось \
         определить, локальный ли это диск. Включите песочницу или, если доверяете репозиторию, \
         посмотрите изменения командой git diff в терминале. Путь: {path}"
    )
}

/// Followed by the file.
pub const REPL_DIFF_INCLUDE: &str = "/diff не запускает git без песочницы. Настройки репозитория \
     подключают другой файл (include), и он может измениться уже после проверки. Если файл на сетевом \
     диске, на том же диске должен лежать проект. Включите песочницу \
     или, если вы доверяете репозиторию, посмотрите изменения командой git diff в терминале. Файл:";

pub fn include(file: &str) -> String {
    format!("{REPL_DIFF_INCLUDE} {}", settings_path(file))
}

/// The count, depth or path length of includes exceeds its limit.
pub fn many_includes() -> String {
    format!(
        "/diff не может проверить подключённые файлы настроек git (include). Допускается не больше \
         {MAX_INCLUDES} подключений и {MAX_DEPTH} уровней вложенности. Путь к каждому файлу должен \
         занимать не больше {MAX_PATH_BYTES} байт. Включите песочницу или посмотрите \
         изменения командой git diff в терминале, если доверяете репозиторию"
    )
}
/// Followed by what git said.
pub const REPL_DIFF_CHECK_FAILED: &str = "/diff не смог проверить каталог git репозитория:";
/// Followed by `filter.<name>` or `hook.<name>`.
pub const REPL_DIFF_BAD_NAME: &str = "/diff не показывает изменения: в настройках git есть фильтр \
     или хук, который нельзя отключить по имени (в имени знак \"=\" или символы не в UTF-8):";
pub const REPL_DIFF_BAD_LISTING: &str =
    "/diff не показывает изменения: не удалось разобрать список настроек от git config";
pub const REPL_DIFF_TOO_MANY_NAMES: &str = "/diff не показывает изменения: в настройках git \
     слишком много фильтров и хуков или у них слишком длинные имена, и отключить их все не получится";
pub const REPL_DIFF_VIRTUAL_FILES: &str = "/diff не показывает изменения: в настройках репозитория \
     есть core.virtualfilesystem. Это программа, которую запускает git от Microsoft, а /diff не \
     запускает программы из настроек репозитория";
/// Followed by the setting.
pub const REPL_DIFF_NOT_IN_FORCE: &str =
    "/diff не показывает изменения: git не принял настройку, с которой /diff его запускает:";
/// In place of what an older git says when it may not fetch.
pub const REPL_DIFF_MISSING_OBJECTS: &str = "Прежнего текста некоторых изменённых файлов нет на \
     диске (частичный клон), а /diff ничего не скачивает.";
