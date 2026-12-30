//! Screen texts of `--worktree`, and why there can be no copy of a repository.

use std::path::Path;

use naparnik_core::display::sanitize;
use naparnik_tools::git_include::{MAX_DEPTH, MAX_INCLUDES, MAX_PATH_BYTES};
use naparnik_tools::git_program::ProgramError;
use naparnik_tools::git_settings::SettingsError;
use naparnik_tools::worktree::named::{Left, Removal};
use naparnik_tools::worktree::{Directories, Error, Staging};

/// Ignored files named at most.
const NAMES: usize = 3;

/// How much of a setting or its name is shown, in characters.
const SETTING: usize = 200;

/// Why git cannot copy the project; also for the agents.
pub(crate) fn no_worktree(error: &Error) -> String {
    match error {
        Error::Program(error) => program(error),
        Error::NotRepository => "проект не в репозитории git (нужны git init и коммит)".to_owned(),
        Error::Untrusted(directory) => crate::text::git_untrusted(directory),
        Error::Staging(problem) => staging(problem),
        Error::Stranded(files) => format!(
            "патч удалил бы файлы. Возможно, агент перенёс их туда, откуда они не попадут в патч ({})",
            sanitize(files)
        ),
        Error::Unreadable(dirs) => unreadable(dirs),
        Error::WalkFailed { dirs, cause } => {
            format!("{}. {}", unreadable(dirs), sanitize(cause))
        }
        Error::Bare => "репозиторий git без рабочего каталога".to_owned(),
        Error::NoCommits => {
            "в репозитории git нет ни одного коммита (нужен хотя бы один)".to_owned()
        }
        Error::Taken(dir) => format!(
            "каталог {} уже есть, и это не копия этого репозитория; выберите другое имя",
            shown(dir)
        ),
        Error::Branch(branch) => {
            format!("ветка {branch} уже есть, а копии с таким именем нет; выберите другое имя")
        }
        Error::Unfinished(dir) => format!(
            "после прерванного запуска Напарник оставил недоделанную копию {}. В ней могут быть \
             ваши файлы или подмодули. Копия остаётся и при запуске из неё. Выберите другое имя \
             или сохраните свою работу и удалите копию командой git worktree remove --force",
            shown(dir)
        ),
        Error::Changed => "в ней только что появились изменения".to_owned(),
        Error::RemovalBusy => "Напарник ещё удаляет другую копию этого проекта".to_owned(),
        Error::NoReflog => {
            "у неё нет журнала ссылок (reflog), и не узнать, не остались ли в ней свои коммиты"
                .to_owned()
        }
        Error::MissingObjects => {
            "в репозитории нет части файлов (частичный клон), а сама программа \
             их не скачивает; выполните git checkout нужного коммита в проекте"
                .to_owned()
        }
        Error::Settings(error) => settings(error),
        Error::Roots { file, error } => format!(
            "не удалось прочитать файл со списком каталогов, которые были открыты командам сеанса ({}). \
             Без этого списка Напарник не запускает git для копий сеанса. Чтобы агенты могли менять код, \
             начните новый сеанс. Если рядом с файлом нет копий (каталогов naparnik-...), его можно \
             удалить и остаться в прежнем сеансе. Файл: {}",
            sanitize(error),
            shown(file)
        ),
        Error::OtherTop(top) => format!("git считает корнем репозитория {}", shown(top)),
        Error::Cancelled => "прервано".to_owned(),
        Error::IncludeTimeout(limit) => {
            format!("{} {} с", crate::text::INCLUDE_TIMEOUT, limit.as_secs())
        }
        Error::CheckTimeout(limit) => {
            format!(
                "Напарник не успел проверить репозиторий за {} с",
                limit.as_secs()
            )
        }
        Error::RemovalTimeout(limit) => {
            format!("Напарник не успел удалить копию за {} с", limit.as_secs())
        }
        Error::Timeout(limit) => {
            format!(
                "git не завершил работу за {} {}",
                limit.as_secs(),
                crate::text::SECONDS_SHORT
            )
        }
        other => other.to_string(),
    }
}

fn unreadable(dirs: &Directories) -> String {
    let named = match (dirs.shown.len(), dirs.more) {
        (0, n) => format!("каталоги (всего {n}, имена неизвестны)"),
        (1, 0) => format!("каталог {}", dirs.quoted()),
        (_, 0) => format!("каталоги {}", dirs.quoted()),
        (_, n) => format!("каталоги {} и ещё {n}", dirs.quoted()),
    };
    format!(
        "git не смог открыть {named} и мог пропустить новые или изменённые файлы. \
         Восстановите доступ, прежде чем сохранять файлы и удалять копию"
    )
}

fn staging(problem: &Staging) -> String {
    let mut reasons = Vec::new();
    if !problem.unreadable.is_empty() {
        reasons.push(unreadable(&problem.unreadable));
    }
    if !problem.nested.is_empty() {
        reasons.push(nested_repositories(&problem.nested));
    }
    if !problem.other.is_empty() {
        reasons.push(format!(
            "git add: {}",
            problem.other.lines().collect::<Vec<_>>().join(" ")
        ));
    }
    sanitize(&reasons.join(". ")).into_owned()
}

fn nested_repositories(nested: &Directories) -> String {
    if nested.shown.is_empty() {
        return format!(
            "git нашёл вложенные репозитории без доступного коммита (всего {}, имена неизвестны)",
            nested.more
        );
    }
    if let ([only], 0) = (nested.shown.as_slice(), nested.more) {
        return format!(
            "в каталоге {only:?} есть вложенный .git, который повреждён или в котором нет коммитов, \
             поэтому git не может взять этот каталог в патч"
        );
    }
    let mut named = nested.quoted();
    if nested.more > 0 {
        named.push_str(&format!(" и ещё в {}", nested.more));
    }
    format!(
        "в каталогах {named} есть вложенные .git, которые повреждены или в которых нет коммитов, \
         поэтому git не может взять эти каталоги в патч"
    )
}

/// Why there is no git to start.
fn program(error: &ProgramError) -> String {
    match error {
        ProgramError::Missing => "программа git не найдена в PATH".to_owned(),
        ProgramError::Mise => crate::text::GIT_MISE.to_owned(),
        ProgramError::InProject(git) => format!(
            "первый git в PATH лежит внутри проекта, а Напарник не запускает git оттуда: {}",
            shown(git)
        ),
        ProgramError::Writable(git) => format!(
            "первый git в PATH лежит в каталоге, куда могут писать команды или агенты, и Напарник его \
             не запускает: {}",
            shown(git)
        ),
    }
}

const UNKNOWN_DISK: &str = "не удалось определить, локальный ли это диск. Разместите \
    настройки git на диске проекта или его оригинала. Напарник не делает копий такого \
    репозитория и патчи в него не записывает. Если проект — связанная рабочая копия, после \
    переноса выполните в основном репозитории git worktree repair с путём к копии. Если диск \
    локальный, проверьте его тип в /proc/self/mountinfo. Напарник определяет, локальный ли \
    диск FUSE, по точному имени типа. Путь";

/// Keep both the start of an include and the file name within the display limit.
pub(crate) fn settings_path(path: &str) -> String {
    let len = path.chars().count();
    if len <= SETTING {
        return sanitize(path).into_owned();
    }
    let start: String = path.chars().take(SETTING / 2).collect();
    let end: String = path.chars().skip(len - SETTING / 2 + 1).collect();
    sanitize(&format!("{start}…{end}")).into_owned()
}

fn unknown_include_disk(file: &str, path: &Path) -> String {
    let file = settings_path(file);
    let path = settings_path(&path.to_string_lossy());
    format!(
        "настройки git подключают файл {file} (include). По пути к нему не удалось определить, \
         локальный ли это диск. Напарник не делает копий такого репозитория и патчи в него \
         не записывает. Храните файл на диске проекта или его оригинала, вне проекта и его \
         копий. Укажите в настройках git абсолютный путь к файлу без \"..\". Место проверки: {path}"
    )
}

fn at_path(message: &str, path: &str) -> String {
    format!("{message}: {}", settings_path(path))
}

/// Why git is not started with the settings of the repository or the user.
fn settings(error: &SettingsError) -> String {
    let naming = |message: &str, name: &str| {
        let name: String = name.chars().take(SETTING).collect();
        format!("{message}: {}", sanitize(&name))
    };
    match error {
        SettingsError::Name(name) => naming(
            "в настройках репозитория есть хук, который нельзя отключить по имени (в имени знак \"=\" \
             или символы не в UTF-8)",
            name,
        ),
        SettingsError::Filter(name) => naming(
            "в настройках репозитория задан фильтр. Напарник не запускает программы из этих \
             настроек, а без фильтра git записал бы файлы в другом виде",
            name,
        ),
        SettingsError::Include(file) => at_path(
            "не подходит файл, который подключают настройки git (include). Напарник не делает \
             копий такого репозитория и патчи в него не записывает. Если файл на сетевом диске, \
             на том же диске должен лежать проект или его оригинал. Файл может измениться после \
             проверки, а в копии по тому же пути может оказаться другой файл. \
             Если в этом сеансе вы открывали каталог командам через /add-dir, --add-dir или \
             [sandbox] writable, закройте доступ и начните новый сеанс. Проверьте файл. Если \
             доверяете этим настройкам, перенесите нужные в .git/config и уберите строку с include. Файл",
            file,
        ),
        SettingsError::ManyIncludes => format!(
            "Напарник не может проверить подключённые файлы настроек git (include). Допускается не \
             больше {MAX_INCLUDES} подключений и {MAX_DEPTH} уровней вложенности. Путь к каждому файлу \
             должен занимать не больше {MAX_PATH_BYTES} байт"
        ),
        SettingsError::Elsewhere(place) => naming(
            "настройки репозитория лежат не в .git проекта, а там, где их могут изменить команды, или \
             путь к ним ведёт через такое место, поэтому копий такого репозитория Напарник не делает \
             и патчи в него не записывает. Место",
            &place.to_string_lossy(),
        ),
        SettingsError::Linked(file) => naming(
            "вместо файла с настройками репозитория стоит ссылка, а то, на что она указывает, может \
             измениться уже после проверки. Замените ссылку обычным файлом, если доверяете этим \
             настройкам. Ссылка",
            &file.to_string_lossy(),
        ),
        SettingsError::Shared(file) => naming(
            "у файла с настройками репозитория есть второе имя (жёсткая ссылка), и через него \
             настройки могут измениться уже после проверки, поэтому копий такого репозитория Напарник \
             не делает и патчи в него не записывает. Если доверяете этим настройкам, замените файл \
             его копией. Файл",
            &file.to_string_lossy(),
        ),
        SettingsError::Unread { file, error } => {
            let message = naming(
                "не удалось узнать, нет ли у файла с настройками репозитория второго имени (жёсткой \
                 ссылки), поэтому копий такого репозитория Напарник не делает и патчи в него не \
                 записывает. Файл",
                &file.to_string_lossy(),
            );
            format!("{message}; ошибка системы: {}", sanitize(error))
        }
        SettingsError::NoWorktreeFile(file) => naming(
            "в настройках репозитория включено extensions.worktreeConfig, а файла, который git тогда \
             читает, нет, и проверить его настройки нельзя, поэтому копий такого репозитория Напарник \
             не делает и патчи в него не записывает. Создайте пустой файл с этим именем. Файл",
            &file.to_string_lossy(),
        ),
        SettingsError::Temporary(place) => naming(
            "основной репозиторий лежит в каталоге временных файлов (TMPDIR), где настройки могут \
             изменить команды, поэтому копий такого репозитория Напарник не делает и патчи в него не \
             записывает. Перенесите основной репозиторий из этого каталога. Каталог git",
            &place.to_string_lossy(),
        ),
        SettingsError::Network(place) => at_path(
            "для настроек git не подходит этот диск. Напарник не делает копий такого репозитория \
             и патчи в него не записывает. Перенесите проект и его репозиторий на один диск, \
             локальный или сетевой. Если проект — связанная рабочая копия, после переноса \
             выполните в основном репозитории git worktree repair с путём к копии. Путь",
            &place.to_string_lossy(),
        ),
        SettingsError::UnknownDisk(place) => at_path(UNKNOWN_DISK, &place.to_string_lossy()),
        SettingsError::UnknownIncludeDisk { file, path } => unknown_include_disk(file, path),
        SettingsError::VirtualFiles => {
            "в настройках репозитория есть core.virtualfilesystem. Это программа, которую запускает \
             git от Microsoft, а Напарник не запускает программы из этих настроек"
                .to_owned()
        }
        SettingsError::Listing => {
            "не удалось разобрать список настроек от git config".to_owned()
        }
        SettingsError::TooLong => {
            "слишком много настроек для передачи git (больше 8000 байт). Проверьте, нет ли в настройках \
             репозитория (.git/config) лишних записей hook.<имя>. В своих настройках git сократите \
             длинные пути в core.excludesFile или core.attributesFile"
                .to_owned()
        }
        SettingsError::NotInForce(setting) => {
            naming("git не принял настройку, с которой его запускает Напарник", setting)
        }
    }
}

fn shown(path: &Path) -> String {
    sanitize(&path.to_string_lossy()).into_owned()
}

pub(super) fn no_copy(error: &Error) -> String {
    format!("рабочая копия не создана: {}", no_worktree(error))
}

pub(super) fn busy(name: &str, why: &str) -> String {
    format!("рабочая копия {name} занята: {why}")
}

pub(super) fn making(root: &Path, branch: &str) -> String {
    format!("Создаю рабочую копию {} на ветке {branch}", shown(root))
}

pub(super) fn interrupted(root: &Path, name: &str) -> String {
    format!(
        "Создание рабочей копии прервано. Напарник оставил каталог {} и отметку о начале копирования. \
         При запуске с тем же именем Напарник снова проверит файлы.\nnaparnik --worktree {name}",
        shown(root)
    )
}

pub(super) fn reused(branch: &str, commit: &str) -> String {
    format!("Рабочая копия на сохранённой ветке {branch}, коммит {commit}")
}

pub(super) fn again(root: &Path) -> String {
    format!("Продолжаю в рабочей копии {}", shown(root))
}

pub(super) fn uncommitted(count: usize) -> String {
    format!("незакоммиченные изменения в копию не попадут, файлов: {count}")
}

pub(super) fn many_files(count: usize) -> String {
    format!("в копии будет много файлов: {count}; она займёт время и место на диске")
}

pub(super) fn copy_on(branch: Option<&str>) -> String {
    match branch {
        Some(branch) => format!("рабочая копия, ветка {}", sanitize(branch)),
        None => "рабочая копия, без ветки".to_owned(),
    }
}

pub(super) fn removed(branch: &str, removal: &Removal) -> String {
    match removal {
        Removal::Complete => {
            format!("Рабочая копия и ветка {branch} удалены: изменений в них не было")
        }
        Removal::BranchLeft => {
            format!("Рабочая копия удалена: изменений в ней не было. Ветка {branch} осталась")
        }
        Removal::LastBranch(commit) => format!(
            "Напарник удалил рабочую копию и сохранил ветку {branch}. Только она содержит коммит \
             {commit}. Если коммит больше не нужен, удалите ветку в каталоге проекта командой git branch -D {branch}"
        ),
    }
}

/// The first [`NAMES`] of `names` and how many there are besides.
fn some_of(names: &[String]) -> String {
    let first: Vec<&str> = names.iter().take(NAMES).map(String::as_str).collect();
    let mut line = sanitize(&first.join(", ")).into_owned();
    if names.len() > NAMES {
        line.push_str(&format!(" и ещё {}", names.len() - NAMES));
    }
    line
}

/// The copy that only ignored files keep; [`how_to_remove_ignored`] is added.
pub(super) fn kept_for_ignored(
    name: &str,
    root: &Path,
    branch: &str,
    ignored: &[String],
) -> String {
    format!(
        "Рабочая копия осталась: {}, ветка {branch}: в ней есть игнорируемые файлы ({}). \
         Продолжить: naparnik --worktree {name}. ",
        shown(root),
        some_of(ignored)
    )
}

pub(super) fn kept_for_patches(root: &Path, branch: &str) -> String {
    format!("Рабочая копия осталась: {}, ветка {branch}. ", shown(root))
}

/// Shown before removal commands even when other reasons also keep the copy.
pub(super) fn pending(name: &str, patches: &[(String, Vec<String>)]) -> String {
    if patches.is_empty() {
        return String::new();
    }
    let sessions = patches.iter().map(|(session, agents)| {
        let agents = agents.join(", ");
        format!("{agents} - naparnik --worktree {name} resume {session}")
    });
    let sessions: Vec<String> = sessions.collect();
    format!(
        "Ещё не применены патчи агентов. Продолжить: {}. ",
        sessions.join("; ")
    )
}

fn locked(reason: &str) -> String {
    let mut words = ", копия заблокирована (git worktree lock)".to_owned();
    if !reason.is_empty() {
        words.push_str(&format!(": {}", sanitize(reason)));
    }
    words
}

pub(super) fn kept(name: &str, root: &Path, branch: &str, left: &Left) -> String {
    let mut line = format!(
        "Рабочая копия осталась: {}, ветка {branch}, изменено файлов: {}, коммитов: {}",
        shown(root),
        left.files,
        left.commits
    );
    if left.hidden > 0 {
        line.push_str(&format!(
            ", файлов с отметкой assume-unchanged или skip-worktree: {}",
            left.hidden
        ));
    }
    if left.operation {
        line.push_str(
            ", не закончена операция git (merge, rebase, cherry-pick, revert или bisect)",
        );
    }
    if left.submodules {
        line.push_str(", в репозитории есть подмодули");
    }
    if let Some(reason) = &left.locked {
        line.push_str(&locked(reason));
    }
    format!("{line}. Продолжить: naparnik --worktree {name}. ")
}

/// Never put a path into a command if displaying it would change it or split the line.
pub(crate) fn manual_path(path: &str, windows: bool) -> bool {
    // Some callers only have a display string, possibly from a non-UTF-8 path.
    if path.contains('\u{fffd}') || path.chars().any(char::is_control) {
        return true;
    }
    if !windows {
        return naparnik_core::display::hides(path);
    }
    path.ends_with('\\')
        || !path
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-:/\\()".contains(c))
}

/// One argument for the suggested commands, or None for manual substitution.
pub(crate) fn command_word(path: &str) -> Option<String> {
    if manual_path(path, cfg!(windows)) {
        None
    } else if cfg!(windows) {
        Some(format!("\"{path}\""))
    } else {
        Some(format!("'{}'", path.replace('\'', r"'\''")))
    }
}

/// A directory in the commands of one advice. The advice stays one line: of a failed tool call the
/// screen shows only the first.
pub(crate) struct Argument {
    /// Its place in every command.
    pub(crate) word: String,
    /// A whole sentence or more to put before the commands; empty when `word` has the directory.
    pub(crate) note: String,
}

/// The quoted directory, or a placeholder and a note with the directory.
pub(crate) fn directory_argument(path: &str) -> Argument {
    if let Some(word) = command_word(path) {
        Argument {
            word,
            note: String::new(),
        }
    } else if cfg!(unix) {
        Argument {
            word: "<каталог>".to_owned(),
            note: format!(
                "В пути {path:?} есть специальные символы. Вместо <каталог> подставьте исходный путь \
                 в кавычках по правилам вашей оболочки. "
            ),
        }
    } else {
        Argument {
            word: "<каталог>".to_owned(),
            note: format!(
                "Каталог для команды: {}. Подставьте его вместо <каталог> без изменений, в кавычках \
                 по правилам вашей оболочки (cmd или PowerShell). ",
                sanitize(path)
            ),
        }
    }
}

pub(crate) fn quoted(path: &Path) -> Argument {
    directory_argument(&path.to_string_lossy())
}

/// Before [`how_to_remove`] when the copy was kept without looking into it.
pub(super) const NOT_LOOKED: &str =
    "Напарник не проверил, есть ли в ней ваши изменения и коммиты: посмотрите сами.";

pub(super) fn after_access(name: &str) -> String {
    format!("Проверьте изменения. Чтобы продолжить работу, выполните naparnik --worktree {name}.")
}

/// When the check failed, the lock state is unknown.
pub(super) fn how_to_remove(
    original: &Path,
    root: &Path,
    branch: &str,
    locked: Option<bool>,
) -> String {
    let Argument { word, note } = quoted(root);
    let unlock = match locked {
        Some(true) => format!("git worktree unlock {word}, затем "),
        Some(false) => String::new(),
        None => format!("если копия заблокирована, сначала git worktree unlock {word}. Затем "),
    };
    format!(
        "{note}Удалить без сохранения, из каталога {}: {unlock}git worktree remove --force {word}, \
         затем git branch -D {branch}",
        shown(original)
    )
}

/// Added to [`kept_for_ignored`]: the branch has no commits of its own, so `-d` is enough.
pub(super) fn how_to_remove_ignored(original: &Path, root: &Path, branch: &str) -> String {
    let Argument { word, note } = quoted(root);
    format!(
        "{note}Удалить вместе с игнорируемыми файлами, из каталога {}: git worktree remove --force {word}, \
         затем git branch -d {branch}",
        shown(original)
    )
}

pub(super) fn not_removed(root: &Path, branch: &str, error: &Error) -> String {
    format!(
        "Рабочая копия {} (ветка {branch}) не удалена: {}",
        shown(root),
        sanitize(no_worktree(error).trim())
    )
}

pub(super) fn return_later(name: &str) -> String {
    format!(". Чтобы вернуться в копию, запустите naparnik --worktree {name}.")
}
