//! Screen texts of the Windows sandbox.

use std::path::Path;

use super::Problem;

/// The state in the status line: what it does and, as plainly, what it does not.
pub(in crate::sandbox) const STATE: &str = "включена, но закрывает только запись на дисках \
     компьютера: сеть, сетевые диски и чтение файлов командам не ограничены. Проект и другие открытые им \
     каталоги получают метку низкого уровня: туда смогут писать и другие программы с этим уровнем; \
     снять её - naparnik sandbox clean";

/// Why there is no sandbox on Windows until the user switches it on.
pub(in crate::sandbox) const SWITCHED_OFF: &str =
    "в Windows она выключена; включить: [sandbox] windows = true в своих настройках";

/// Output that suggests a command was not allowed to write (Windows and its programs, English and
/// Russian).
pub const DENIAL_MARKERS: &[&str] = &[
    "Access is denied",
    "Отказано в доступе",
    "UnauthorizedAccess",
    "PermissionDenied",
    "os error 5)",
    super::SHELL_FAILED[0],
    super::SHELL_FAILED[1],
];

/// See [`super::shell_refused`].
pub(in crate::sandbox) const SHELL_REFUSED: &str = "В песочнице Windows не запускаются sh, bash и другие программы \
     MSYS2 из Git for Windows, поэтому git не выполнит в ней хуки и псевдонимы с \"!\". Такой \
     команде нужен запуск без песочницы";

/// See [`super::super::CommandSandbox::slow_text`].
pub(in crate::sandbox) const SLOW: &str = "Песочница Windows раздаёт права на файлы. Команда запустится, когда \
     она закончит; в большом каталоге первый раз это занимает время";

/// Why a directory is not added to the project now ([`super::super::CommandSandbox::busy_text`]).
pub(in crate::sandbox) const BUSY: &str = "права ещё раздаются, повторите позже";

/// The warning at the start of a session about a `writable` directory that is not opened
/// ([`super::leads_out`]).
pub(in crate::sandbox) fn led_out(path: &Path, target: &Path) -> String {
    format!(
        "[sandbox] writable: каталог {} не открыт командам для записи. Он лежит в проекте или в другом \
         каталоге из writable, но на его месте или на пути к нему стоит ссылка, которая ведёт наружу, в {}. Если так и задумано, \
         укажите в writable сам каталог {1}; если нет, уберите ссылку",
        super::plain(path).display(),
        super::plain(target).display()
    )
}

/// What makes the closed directory `path` smaller.
fn fewer_files(path: &Path) -> &'static str {
    if path.ends_with("modules") {
        "для подмодулей помогает git submodule foreach git gc"
    } else {
        "для репозитория помогает git gc"
    }
}

pub(super) fn problem(problem: &Problem) -> String {
    match problem {
        Problem::Drive(root) => format!(
            "{} - целый диск; запустите naparnik в каталоге проекта или уберите диск из [sandbox] \
             writable",
            root.display()
        ),
        Problem::Network(root) => format!(
            "{} - на сетевом диске, песочница Windows там не работает",
            root.display()
        ),
        Problem::NoAccessLists(root) => format!(
            "{} - на диске без прав доступа к файлам (FAT, exFAT), песочница Windows там не \
             работает",
            root.display()
        ),
        Problem::Contains { root, path } => format!(
            "нельзя открыть командам запись в {}: туда входит {}; запустите naparnik в каталоге проекта \
             или укажите в [sandbox] writable каталог поменьше",
            root.display(),
            path.display()
        ),
        Problem::Link(path) => format!(
            "{} - ссылка: песочница не может защитить то, на что она ведёт; замените её настоящим \
             каталогом или файлом",
            path.display()
        ),
        Problem::Moved(path) => format!(
            "{} - путь ведёт не туда, куда вёл в начале сеанса; проверьте, не стала ли частью пути \
             ссылка, и запустите naparnik заново",
            path.display()
        ),
        Problem::AccessList { path, error } => format!(
            "не удалось изменить права доступа {}: {error}",
            path.display()
        ),
        Problem::Label { path, error } => format!(
            "не удалось поставить на {} метку уровня целостности, без неё песочница Windows не \
             работает: {error}. Нужно право менять владельца этого каталога. Дайте себе полный доступ к нему \
             или выключите песочницу настройкой [sandbox] windows = false. Часть каталогов уже могла получить \
             права и метки песочницы, их снимает naparnik sandbox clean",
            path.display()
        ),
        Problem::Waited(path) => format!(
            "права на {} всё ещё раздаёт или снимает другой запущенный naparnik; повторите позже. Если \
             других нет, завершите программы, оставшиеся от прежних команд",
            path.display()
        ),
        Problem::TooManyClosed { path, limit } => format!(
            "в {} больше {limit} файлов и каталогов, песочница не может проверить, закрыты ли они от команд; \
             уменьшите их число ({}) или выключите песочницу настройкой [sandbox] windows = false",
            path.display(),
            fewer_files(path)
        ),
        Problem::Temp(error) => {
            format!("не удалось создать временный каталог для команд: {error}")
        }
        Problem::Protect(error) => {
            format!("не удалось закрыть память naparnik от команд: {error}")
        }
        Problem::Program => "не найден собственный файл программы naparnik".to_owned(),
    }
}
