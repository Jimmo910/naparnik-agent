//! `/diff`: the changes of the project (`git diff` by file, `git diff --stat` for `/diff stat`,
//! the names of untracked files), hardened against a hostile repository.
//!
//! Each command is fixed (no shell): optional locks, fsmonitor and hooks off, no implicit bare
//! repository (`safe.bareRepository=explicit`: a bare repository planted at the project root
//! next to a broken `.git` is refused), no external diff
//! drivers or textconv filters, submodules not looked into (git would run `git status` in each,
//! with that repository's config), no system config, no pager, no terminal prompt. `git` is
//! resolved once from `PATH` to an absolute path, and a `git` that resolves inside the project
//! directory is refused (on Windows a bare `git` would also be looked up in the current
//! directory first).
//!
//! Filter drivers (`filter.<name>.clean`, `.smudge`, `.process`, chosen by `.gitattributes` or
//! `.git/info/attributes`) cannot be switched off as a whole, and `git diff` runs the clean
//! filter on changed files. So [`filter_overrides`] first lists (with `git config`, which runs
//! nothing) every driver the repository's own config defines and switches each off by name with
//! `-c` ([`naparnik_tools::git_settings`]): that config may have been written by a sandboxed command
//! (on Linux a command can create a `.git` where there was none), and `/diff` then runs nothing it
//! names. A name that `-c` cannot carry exactly is a refusal, and so are more names than git is sure
//! to keep. The list is then made once more with these options: `/diff` goes on only when git has
//! taken every one of them.
//! Drivers of the user's global config are kept (out of reach of sandboxed commands; git-lfs
//! lives there), unless the repository sets extensions or the storage of git-lfs. A driver of the
//! user is a program of its own: which settings and files of the repository it reads is not up to
//! `/diff`. The hooks a config names itself
//! (`hook.<name>.command`, git 2.54 and later) are
//! not files, `core.hooksPath` does not concern them, and `git diff` may refresh the index, which
//! has a hook: they are switched off by name in the same way.
//!
//! Nothing is fetched: in a partial clone git would get missing objects from the remote by the
//! settings of the repository (`core.sshCommand`, a credential helper). [`DIFF_ENV`] switches
//! that off, and for a git before 2.45.1, which may not know `GIT_NO_LAZY_FETCH`, a value of
//! `fetch.parallel` that `git fetch` refuses ends it before it connects anywhere. What git starts
//! gets these variables and options too ([`FIXED_SETTINGS`]). A repository that sets
//! `core.virtualfilesystem`, a program of microsoft/git, is refused.
//!
//! On top of that, when the session's sandbox is active git runs under
//! it, like a command of the model; without the sandbox `/diff` first asks `git rev-parse
//! --git-common-dir` and refuses unless the repository keeps its config and hooks in
//! `<root>/.git` (a `commondir` file or a `.git` file pointing elsewhere could have been planted
//! by an earlier command), on a disk of this computer, not through a link and in a file with one
//! name ([`naparnik_tools::git_place`]). A file that the repository's config includes has to lie outside
//! of the project then ([`naparnik_tools::git_include`]), as for the copies of a repository. After this
//! check git is started with the directories that were checked ([`Checked`]).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::time::Duration;

use crate::text as common;
use naparnik_core::display::sanitize;
use naparnik_core::sandbox::{CommandSandbox, Prepared};
use naparnik_tools::command::git_output;
use naparnik_tools::git_dirs::{self, Refusal};
use naparnik_tools::git_place;
use naparnik_tools::git_program::{self, ProgramError};
use naparnik_tools::git_settings::{
    FIXED_SETTINGS, LIST_SETTINGS, NO_FETCH_ENV, SettingsError, check_in_force, check_length,
    switched_off,
};

mod checked;
mod includes;
mod text;

use checked::Checked;
use includes::with_includes;

/// The subcommand of the summary.
const STAT_ARGS: [&str; 5] = [
    "diff",
    "--stat",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=all",
];

/// The subcommand of the patch; names of files are left as they are (not octal), the headers do not
/// depend on the user's prefixes.
const PATCH_ARGS: [&str; 9] = [
    "-c",
    "core.quotePath=false",
    "diff",
    "--no-color",
    "--src-prefix=a/",
    "--dst-prefix=b/",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=all",
];

/// The subcommand that names the untracked files, separated by NUL.
const UNTRACKED_ARGS: [&str; 4] = ["ls-files", "--others", "--exclude-standard", "-z"];

/// What a run of git for `/diff` shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    /// `git diff --stat`.
    Stat,
    /// The patch.
    Patch,
    /// The untracked files (`git ls-files`).
    Untracked,
}

/// The environment `git` gets on top of the inherited one (without `NAPARNIK_*` and `GIT_CONFIG`).
pub const DIFF_ENV: [(&str, &str); 5] = [
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_PAGER", "cat"),
    NO_FETCH_ENV[0],
    NO_FETCH_ENV[1],
];

/// The git of `/diff` ([`git_program::find`]). `Err`: the message to print.
pub fn resolve_git(
    path_var: Option<&OsStr>,
    cwd: &Path,
    project_root: &Path,
    write_roots: &[PathBuf],
) -> Result<PathBuf, String> {
    let found = git_program::find(path_var, cwd, project_root, write_roots);
    let refused = |why: &str, git: &Path| format!("{why} {}", sanitize(&git.display().to_string()));
    found.map_err(|error| match error {
        ProgramError::Missing => text::REPL_DIFF_NO_GIT.to_owned(),
        ProgramError::Mise => common::GIT_MISE.to_owned(),
        ProgramError::InProject(git) => refused(text::REPL_DIFF_GIT_IN_PROJECT, &git),
        ProgramError::Writable(git) => refused(text::REPL_DIFF_GIT_IN_WRITE_ROOT, &git),
    })
}

/// The settings of every git call of `/diff`. `safe.bareRepository=explicit`: git does not take a
/// directory for a bare repository unless told so, so a bare repository a command planted at the
/// project root (its `config` naming programs) is refused, not used.
fn fixed_settings<'a>() -> impl Iterator<Item = &'a str> {
    FIXED_SETTINGS
        .into_iter()
        .chain(["safe.bareRepository=explicit"])
}

/// The options before the subcommand of every git call of `/diff` ([`filter_overrides`] go between
/// them and the subcommand).
fn git_options() -> impl Iterator<Item = &'static str> {
    std::iter::once("--no-optional-locks").chain(fixed_settings().flat_map(|it| ["-c", it]))
}

/// How much of a name or a setting a message shows, in characters.
const SHOWN_NAME: usize = 200;

/// How long the common-directory check may take.
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

/// The output of `cmd`, or `None` when it has not ended within `limit`: it is stopped then, as when
/// the future is dropped. Every git of `/diff` runs through it: on Windows with a console of its own
/// (a filter of the user's config would otherwise change the one of the program) and in a job
/// ([`git_output`]).
async fn output_within(
    cmd: tokio::process::Command,
    limit: Duration,
) -> Option<std::io::Result<Output>> {
    tokio::time::timeout(limit, git_output(cmd)).await.ok()
}

/// `argv` as a command in `root` with the `/diff` environment: without `NAPARNIK_*` and without
/// the variables `hidden` names, plus [`DIFF_ENV`]. Without `GIT_CONFIG` too: it names the file to
/// list for `git config` alone, and the list is to be of the settings `git diff` reads.
fn git_command(
    argv: &[String],
    root: &Path,
    hidden: impl Fn(&str) -> bool,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars_os() {
        let name_text = name.to_string_lossy();
        if name_text.starts_with("NAPARNIK_") || hidden(&name_text) {
            cmd.env_remove(&name);
        }
    }
    cmd.env_remove("GIT_CONFIG").envs(DIFF_ENV);
    cmd
}

/// [`git_command`] for an `argv` that `sandbox` has wrapped, with the environment of its start.
fn wrapped_command(
    argv: &[String],
    root: &Path,
    sandbox: &CommandSandbox,
) -> tokio::process::Command {
    let mut cmd = git_command(argv, root, |name| sandbox.hides_env(name));
    cmd.envs(sandbox.launcher_env());
    cmd
}

/// The plain `git` argument list of `/diff` with `overrides` ([`filter_overrides`]).
fn diff_argv(git: &Path, overrides: &[String], show: Show) -> Vec<String> {
    let diff: &[&str] = match show {
        Show::Stat => &STAT_ARGS,
        Show::Patch => &PATCH_ARGS,
        Show::Untracked => &UNTRACKED_ARGS,
    };
    std::iter::once(git.display().to_string())
        .chain(git_options().map(str::to_owned))
        .chain(overrides.iter().cloned())
        .chain(diff.iter().map(|a| (*a).to_owned()))
        .collect()
}

/// The `/diff` command for `git` (absolute) in `root` with `overrides` ([`filter_overrides`]),
/// without the sandbox.
pub fn plain_diff_command(
    git: &Path,
    root: &Path,
    overrides: &[String],
    show: Show,
) -> tokio::process::Command {
    git_command(&diff_argv(git, overrides, show), root, |_| false)
}

/// The `/diff` command for `git` (absolute) in `root`, the repository's filter drivers off
/// ([`filter_overrides`]): under `sandbox` when it is active (the variables the sandbox hides
/// are removed as for a command of the model), otherwise plain, with the directories that
/// [`check_common_dir`] has checked ([`Checked`]), after a look at the files the repository's config
/// includes ([`with_includes`]).
/// `Err`: the message to print (refused by the sandbox, or a check).
pub async fn diff_command(
    git: &Path,
    root: &Path,
    sandbox: &CommandSandbox,
    show: Show,
) -> Result<tokio::process::Command, String> {
    let overrides = filter_overrides(git, root, sandbox).await?;
    if sandbox.is_active() {
        match sandbox.prepare(&diff_argv(git, &overrides, show)) {
            Prepared::Wrapped(argv) => return Ok(wrapped_command(&argv, root, sandbox)),
            Prepared::Refused(refusal) => return Err(refusal.screen),
            Prepared::Plain { .. } => {}
        }
    }
    let (checked, listed, mounts) = Checked::new(git, root, &overrides).await?;
    let overrides = with_includes(&checked, &sandbox.policy(), overrides, &listed, mounts).await?;
    Ok(checked.with_dirs(plain_diff_command(git, root, &overrides, show)))
}

/// The `-c` options that switch off every filter driver and hook the repository's config defines
/// (scopes `local` and `worktree`, with the files they include; [`switched_off`]). Listed with
/// [`LIST_SETTINGS`], which runs nothing; under `sandbox` when it is active (git reads the
/// repository's config, which a command may have written). A second list, of a git with these
/// options, shows that it has taken them all. `Err`: the message to print
/// (git failed, refused by the sandbox, a name that a `-c` option cannot carry exactly, too many
/// names, or an option git has not taken).
pub async fn filter_overrides(
    git: &Path,
    root: &Path,
    sandbox: &CommandSandbox,
) -> Result<Vec<String>, String> {
    let listed = settings_list(overrides_command(git, root, sandbox, &[])?).await?;
    let overrides = parse_overrides(&listed)?;
    let listed = settings_list(overrides_command(git, root, sandbox, &overrides)?).await?;
    check_overrides(&listed, &overrides)?;
    Ok(overrides)
}

/// The output of an [`overrides_command`].
async fn settings_list(cmd: tokio::process::Command) -> Result<Output, String> {
    match output_within(cmd, CHECK_TIMEOUT).await {
        Some(Ok(output)) => Ok(output),
        Some(Err(e)) => Err(format!("{}: {e}", text::REPL_DIFF_RUN_FAILED)),
        None => Err(timed_out(text::SETTINGS_TIMEOUT, CHECK_TIMEOUT)),
    }
}

/// The plain argument list of a git of `/diff` that is to print settings: `args` after `overrides`.
fn config_argv<'a>(
    git: &Path,
    overrides: &[String],
    args: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    std::iter::once(git.display().to_string())
        .chain(git_options().map(str::to_owned))
        .chain(overrides.iter().cloned())
        .chain(args.into_iter().map(str::to_owned))
        .collect()
}

/// The `git config` command of [`filter_overrides`] with `overrides`: under `sandbox` when it is
/// active (the variables it hides removed), plain otherwise. `Err`: the sandbox refused it.
pub fn overrides_command(
    git: &Path,
    root: &Path,
    sandbox: &CommandSandbox,
    overrides: &[String],
) -> Result<tokio::process::Command, String> {
    asking_command(&config_argv(git, overrides, LIST_SETTINGS), root, sandbox)
}

/// `argv`, a git that only answers, as a command: under `sandbox` when it is active, plain
/// otherwise. `Err`: the sandbox refused it.
fn asking_command(
    argv: &[String],
    root: &Path,
    sandbox: &CommandSandbox,
) -> Result<tokio::process::Command, String> {
    if !sandbox.is_active() {
        return Ok(git_command(argv, root, |_| false));
    }
    match sandbox.prepare(argv) {
        Prepared::Wrapped(wrapped) => Ok(wrapped_command(&wrapped, root, sandbox)),
        Prepared::Refused(refusal) => Err(refusal.screen),
        Prepared::Plain { .. } => Ok(git_command(argv, root, |_| false)),
    }
}

/// The `-c` options of [`filter_overrides`] from what `git config` printed.
fn parse_overrides(output: &Output) -> Result<Vec<String>, String> {
    options_for(listing(output)?)
}

/// The `-c` options that switch off what `listed` defines ([`switched_off`]).
fn options_for(listed: &[u8]) -> Result<Vec<String>, String> {
    let settings = switched_off(listed).map_err(|error| refusal(&error))?;
    let options = settings.into_iter();
    let overrides: Vec<String> = options.flat_map(|it| ["-c".to_owned(), it]).collect();
    check_length(settings_with(&overrides)).map_err(|error| refusal(&error))?;
    Ok(overrides)
}

/// Whether a git started with `overrides` has taken them and [`fixed_settings`], from what
/// `git config` printed with the same options.
fn check_overrides(output: &Output, overrides: &[String]) -> Result<(), String> {
    check_in_force(listing(output)?, settings_with(overrides)).map_err(|error| refusal(&error))
}

/// The settings of all the `-c` options of a git with `overrides`: only they have a `=` there.
/// `core.quotePath` of [`PATCH_ARGS`] is not among them: it only changes how names are shown.
fn settings_with(overrides: &[String]) -> impl Iterator<Item = &str> {
    let overrides = overrides.iter().map(String::as_str);
    fixed_settings().chain(overrides.filter(|it| it.contains('=')))
}

/// The list `git config` printed, or the message about one that failed.
fn listing(output: &Output) -> Result<&[u8], String> {
    if output.status.success() {
        return Ok(&output.stdout);
    }
    let why = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "{} {}",
        text::REPL_DIFF_CHECK_FAILED,
        sanitize(why.trim())
    ))
}

/// The message about settings that cannot be switched off.
fn refusal(error: &SettingsError) -> String {
    let naming = |message: &str, name: &str| {
        let name: String = name.chars().take(SHOWN_NAME).collect();
        format!("{message} {}", sanitize(&name))
    };
    let placed = |message: &str, place: &Path| naming(message, &place.display().to_string());
    match error {
        // Only the copies of a repository refuse a filter that can be switched off.
        SettingsError::Name(name) | SettingsError::Filter(name) => {
            naming(text::REPL_DIFF_BAD_NAME, name)
        }
        SettingsError::Include(file) => naming(text::REPL_DIFF_INCLUDE, file),
        SettingsError::ManyIncludes => text::many_includes(),
        // Only the copies of a repository refuse the temporary directory.
        SettingsError::Elsewhere(place) | SettingsError::Temporary(place) => {
            placed(text::REPL_DIFF_FOREIGN_COMMON_DIR, place)
        }
        SettingsError::Linked(file) => placed(text::REPL_DIFF_LINKED_SETTINGS, file),
        SettingsError::Shared(file) => placed(text::REPL_DIFF_SHARED_SETTINGS, file),
        SettingsError::Unread { file, error } => format!(
            "{}{} {}",
            placed(text::REPL_DIFF_UNREAD_SETTINGS, file),
            text::REPL_DIFF_SYSTEM_ERROR,
            sanitize(error)
        ),
        SettingsError::NoWorktreeFile(file) => placed(text::REPL_DIFF_NO_WORKTREE_FILE, file),
        SettingsError::Network(place) => placed(text::REPL_DIFF_NETWORK_SETTINGS, place),
        SettingsError::UnknownDisk(place) => placed(text::REPL_DIFF_UNKNOWN_DISK, place),
        SettingsError::VirtualFiles => text::REPL_DIFF_VIRTUAL_FILES.to_owned(),
        SettingsError::Listing => text::REPL_DIFF_BAD_LISTING.to_owned(),
        SettingsError::TooLong => text::REPL_DIFF_TOO_MANY_NAMES.to_owned(),
        SettingsError::NotInForce(setting) => naming(text::REPL_DIFF_NOT_IN_FORCE, setting),
    }
}

/// What `/diff` starts, or says instead.
pub enum Start {
    /// This command (under the sandbox when it is active).
    Run(tokio::process::Command),
    /// The project is not a git repository.
    NotGit,
    /// The message to print as an error.
    Error(String),
}

/// The `/diff` command of the project `root` (none without a `.git`): `git` is resolved once
/// per dialogue into `git`
/// (from `path`, the value of `PATH`, relative entries from `cwd`; a failure is tried again
/// next time), then [`diff_command`].
pub async fn start(
    git: &mut Option<PathBuf>,
    path: Option<&OsStr>,
    cwd: &Path,
    root: &Path,
    sandbox: &CommandSandbox,
    show: Show,
) -> Start {
    if !root.join(".git").exists() {
        return Start::NotGit;
    }
    let program = match git {
        Some(program) => program.clone(),
        None => {
            let policy = sandbox.policy();
            let excluded = git_program::excluded(&policy.write_roots, &policy.data_dir);
            match resolve_git(path, cwd, root, &excluded) {
                Ok(program) => git.insert(program).clone(),
                Err(message) => return Start::Error(message),
            }
        }
    };
    match diff_command(&program, root, sandbox, show).await {
        Ok(cmd) => Start::Run(cmd),
        Err(message) => Start::Error(message),
    }
}

/// The top of the work tree, when `git rev-parse --git-common-dir` in `root` names `<root>/.git`
/// (compared canonical) and the config there is in a place of its own ([`git_place::check_own`]).
/// Git finds the repository itself here, and checks whose it is. Otherwise the
/// config and hooks git would use come from elsewhere (a `commondir` file, a `.git` file, a link, a
/// network drive, `GIT_DIR`/`GIT_COMMON_DIR`) or the config has another name, and `/diff` does not run
/// git there without a sandbox. `rev-parse` itself runs no filters, drivers or hooks.
pub async fn check_common_dir(
    git: &Path,
    root: &Path,
) -> Result<(PathBuf, git_place::Mounts), String> {
    let args = ["rev-parse", "--git-common-dir", "--show-toplevel"];
    let argv = config_argv(git, &[], args);
    let cmd = git_command(&argv, root, |_| false);
    let output = match output_within(cmd, CHECK_TIMEOUT).await {
        Some(Ok(output)) if output.status.success() => output,
        Some(Ok(output)) => {
            let why = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "{} {}",
                text::REPL_DIFF_CHECK_FAILED,
                sanitize(why.trim())
            ));
        }
        Some(Err(e)) => return Err(format!("{}: {e}", text::REPL_DIFF_RUN_FAILED)),
        None => return Err(timed_out(text::REPOSITORY_TIMEOUT, CHECK_TIMEOUT)),
    };
    let (named, top) = two_lines(&output.stdout);
    let named = String::from_utf8_lossy(named);
    let common = root.join(named.trim_end_matches('\r'));
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let own = root.join(".git");
    if canonical(&common) == canonical(&own) {
        // Without a sandbox commands may write everywhere: no directory is closed to them.
        let checked = git_place::check_own(root).map(|mounts| (printed_path(top), mounts));
        checked.map_err(|error| refusal(&error))
    } else {
        Err(format!(
            "{} {}",
            text::REPL_DIFF_FOREIGN_COMMON_DIR,
            sanitize(&common.display().to_string())
        ))
    }
}

/// The first line of `printed` and the rest, without the line feed at its end: the rest is one path,
/// which may have line feeds of its own.
fn two_lines(printed: &[u8]) -> (&[u8], &[u8]) {
    let printed = printed.strip_suffix(b"\n").unwrap_or(printed);
    let end = printed.iter().position(|&byte| byte == b'\n');
    let end = end.unwrap_or(printed.len());
    (&printed[..end], printed.get(end + 1..).unwrap_or_default())
}

/// The path that git has printed as `bytes`.
#[cfg(unix)]
fn printed_path(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt as _;
    OsStr::from_bytes(bytes).into()
}

#[cfg(windows)]
fn printed_path(bytes: &[u8]) -> PathBuf {
    String::from_utf8_lossy(bytes).into_owned().into()
}

/// Where `/diff` runs git, and for how long at most.
pub struct Project<'a> {
    pub path: Option<&'a OsStr>,
    pub cwd: &'a Path,
    pub root: &'a Path,
    pub sandbox: &'a CommandSandbox,
    pub limit: Duration,
}

/// The changes of the working tree: the patch and the untracked files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub patch: String,
    pub untracked: Vec<String>,
}

/// Why `/diff` has nothing to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    NotGit,
    /// The message to print as an error.
    Error(String),
}

/// The changes of the project, each command of git started like that of `/diff stat`.
pub async fn changes(git: &mut Option<PathBuf>, of: &Project<'_>) -> Result<Changes, Refused> {
    let patch = stdout_of(git, of, Show::Patch).await?;
    let untracked = stdout_of(git, of, Show::Untracked).await?;
    let untracked = untracked.split('\0').filter(|name| !name.is_empty());
    Ok(Changes {
        patch,
        untracked: untracked.map(str::to_owned).collect(),
    })
}

/// What `/diff stat` prints: the summary, or what a git that failed has said.
pub async fn stat(git: &mut Option<PathBuf>, of: &Project<'_>) -> Result<String, Refused> {
    let output = output_of(git, of, Show::Stat).await?;
    Ok(diff_text(&output))
}

async fn stdout_of(
    git: &mut Option<PathBuf>,
    of: &Project<'_>,
    show: Show,
) -> Result<String, Refused> {
    let output = output_of(git, of, show).await?;
    if !output.status.success() {
        return Err(Refused::Error(diff_text(&output)));
    }
    Ok(if show == Show::Patch {
        crate::patch_text::decode(&output.stdout)
    } else {
        String::from_utf8_lossy(&output.stdout).into_owned()
    })
}

/// What git has said for `show`. When it has not worked, git is asked whether it takes the project for
/// a repository and trusts its owner: `git diff` itself does not name that cause.
async fn output_of(
    git: &mut Option<PathBuf>,
    of: &Project<'_>,
    show: Show,
) -> Result<Output, Refused> {
    let result = launched(git, of, show).await;
    let has_failed = match &result {
        Ok(output) => !output.status.success(),
        Err(refused) => *refused != Refused::NotGit,
    };
    if has_failed && let Some(git) = git.as_deref() {
        check_repository(git, of.root, of.sandbox).await?;
    }
    result
}

/// An error when git does not take `root` for a repository, or does not trust it because of its owner
/// ([`git_dirs::refusal`]). Any other answer is not looked at here.
async fn check_repository(
    git: &Path,
    root: &Path,
    sandbox: &CommandSandbox,
) -> Result<(), Refused> {
    let argv = config_argv(git, &[], ["rev-parse", "--git-dir"]);
    let Ok(mut cmd) = asking_command(&argv, root, sandbox) else {
        return Ok(());
    };
    cmd.env("LC_ALL", "C");
    let Some(Ok(output)) = output_within(cmd, CHECK_TIMEOUT).await else {
        return Ok(());
    };
    if output.status.success() {
        return Ok(());
    }
    match git_dirs::refusal(&output.stderr, root) {
        Some(Refusal::NotRepository) => Err(Refused::NotGit),
        Some(Refusal::Untrusted(directory)) => {
            Err(Refused::Error(common::git_untrusted(&directory)))
        }
        None => Ok(()),
    }
}

async fn launched(
    git: &mut Option<PathBuf>,
    of: &Project<'_>,
    show: Show,
) -> Result<Output, Refused> {
    let cmd = match start(git, of.path, of.cwd, of.root, of.sandbox, show).await {
        Start::Run(cmd) => cmd,
        Start::NotGit => return Err(Refused::NotGit),
        Start::Error(message) => return Err(Refused::Error(message)),
    };
    let operation = match show {
        Show::Patch | Show::Stat => text::REPL_DIFF_TIMEOUT,
        Show::Untracked => text::UNTRACKED_TIMEOUT,
    };
    output_within(cmd, of.limit)
        .await
        .ok_or_else(|| Refused::Error(timed_out(operation, of.limit)))?
        .map_err(|e| Refused::Error(format!("{}: {e}", text::REPL_DIFF_RUN_FAILED)))
}

/// The message about a git that did not finish within `limit`.
fn timed_out(operation: &str, limit: Duration) -> String {
    format!("{operation} {} {}", limit.as_secs(), common::SECONDS_SHORT)
}

/// The changes as the line dialogue prints them: at most `limit` lines of the patch and as many
/// names of untracked files.
pub fn printed(changes: &Changes, limit: usize) -> String {
    if changes.patch.trim().is_empty() && changes.untracked.is_empty() {
        return text::REPL_DIFF_CLEAN.to_owned();
    }
    let mut out: Vec<String> = changes
        .patch
        .lines()
        .take(limit)
        .map(|line| sanitize(line).into_owned())
        .collect();
    let left = changes.patch.lines().count().saturating_sub(limit);
    if left > 0 {
        out.push(common::diff_cut(left));
    }
    if !changes.untracked.is_empty() {
        out.push(common::DIFF_UNTRACKED.to_owned());
        let names = changes.untracked.iter().take(limit);
        out.extend(names.map(|name| format!("  {}", sanitize(name))));
    }
    out.join("\n")
}

/// What `/diff` prints for the finished command.
pub fn diff_text(output: &std::process::Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    if output.status.success() {
        if stdout.trim().is_empty() {
            return text::REPL_DIFF_CLEAN.to_owned();
        }
        return sanitize(stdout.trim_end()).into_owned();
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let code = output
        .status
        .code()
        .map_or_else(|| "?".to_owned(), |c| c.to_string());
    // Git blames the value `/diff` has given the setting. What it wanted to fetch is not there.
    let said = if stderr.lines().any(refuses_to_fetch) {
        text::REPL_DIFF_MISSING_OBJECTS
    } else {
        stderr.trim_end()
    };
    let body = format!("{}\n{said}", stdout.trim_end());
    format!(
        "{}\n{} {code}",
        sanitize(body.trim()),
        text::REPL_DIFF_FAILED
    )
}

/// Whether `line` is what `git fetch` says about the value it is given: "fatal: fetch.parallel cannot
/// be negative", all but the key in the user's language. A file may have the same name.
fn refuses_to_fetch(line: &str) -> bool {
    line.split_once(": ")
        .is_some_and(|(_, said)| said.starts_with("fetch.parallel "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The user's git in `cwd`, for the tests of `/diff` with a real repository.
    pub(super) fn git(cwd: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn changes_show_windows_1251_lines_under_a_utf8_header() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git(root, &["init", "-q"]);
        git(root, &["config", "core.autocrlf", "false"]);
        let file = root.join("Модуль.bsl");
        std::fs::write(&file, b"// \xc0\r\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "module"]);
        std::fs::write(file, b"// \xc1\r\n").unwrap();
        let path = std::env::var_os("PATH");
        let of = Project {
            path: path.as_deref(),
            cwd: root,
            root,
            sandbox: &CommandSandbox::off(),
            limit: Duration::from_secs(20),
        };
        let patch = changes(&mut None, &of).await.unwrap().patch;
        assert!(patch.contains("Модуль.bsl"), "{patch}");
        assert!(patch.contains("-// А\r\n+// Б\r\n"), "{patch}");
    }

    /// The options of [`filter_overrides`] alone.
    pub(super) async fn overrides_of(
        git: &Path,
        root: &Path,
        sandbox: &CommandSandbox,
    ) -> Result<Vec<String>, String> {
        filter_overrides(git, root, sandbox).await
    }

    /// A `git` that hangs does not hold `/diff` (and every later command) forever.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_does_not_finish_is_given_up_after_the_limit() {
        let mut slow = tokio::process::Command::new("sleep");
        slow.arg("30");
        let started = std::time::Instant::now();
        assert!(
            output_within(slow, Duration::from_millis(200))
                .await
                .is_none()
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        let quick = tokio::process::Command::new("true");
        let output = output_within(quick, Duration::from_secs(10)).await;
        assert!(matches!(output, Some(Ok(o)) if o.status.success()));
    }

    #[test]
    fn the_command_has_the_exact_arguments_and_environment() {
        let hooks = if cfg!(windows) {
            "core.hooksPath=C:/<none>"
        } else {
            "core.hooksPath=/dev/null"
        };
        let overrides = ["-c".to_owned(), "filter.x.clean=".to_owned()];
        let cmd = plain_diff_command(
            Path::new("/usr/bin/git"),
            Path::new("/work/p"),
            &overrides,
            Show::Stat,
        );
        let inner = cmd.as_std();
        assert_eq!(inner.get_program(), "/usr/bin/git");
        let args: Vec<&OsStr> = inner.get_args().collect();
        assert_eq!(
            args,
            [
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.useBuiltinFSMonitor=false",
                "-c",
                hooks,
                "-c",
                "fetch.parallel=-1",
                "-c",
                "core.unsetenvvars=PERL5LIB",
                "-c",
                "core.useGvfsHelper=false",
                "-c",
                "safe.bareRepository=explicit",
                "-c",
                "filter.x.clean=",
                "diff",
                "--stat",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=all",
            ]
            .map(OsStr::new)
        );
        let envs: Vec<(&OsStr, Option<&OsStr>)> =
            inner.get_envs().filter(|(_, v)| v.is_some()).collect();
        assert_eq!(
            envs,
            [
                ("GIT_ALLOW_PROTOCOL", "none"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_PAGER", "cat"),
                ("GIT_TERMINAL_PROMPT", "0"),
            ]
            .map(|(k, v)| (OsStr::new(k), Some(OsStr::new(v))))
        );
        assert_eq!(inner.get_current_dir(), Some(Path::new("/work/p")));
    }

    /// The patch and the untracked names are asked for with the same options, filters off and
    /// environment as the summary.
    #[test]
    fn the_patch_and_the_untracked_names_keep_the_options() {
        let overrides = ["-c".to_owned(), "filter.x.clean=".to_owned()];
        for (show, rest) in [
            (Show::Patch, PATCH_ARGS.as_slice()),
            (Show::Untracked, UNTRACKED_ARGS.as_slice()),
        ] {
            let argv = diff_argv(Path::new("/usr/bin/git"), &overrides, show);
            let want: Vec<&str> = std::iter::once("/usr/bin/git")
                .chain(git_options())
                .chain(["-c", "filter.x.clean="])
                .chain(rest.iter().copied())
                .collect();
            assert_eq!(argv, want, "{show:?}");
        }
        assert!(PATCH_ARGS.contains(&"--no-ext-diff") && PATCH_ARGS.contains(&"--no-textconv"));
    }

    /// The line dialogue cuts a long patch and says by how much.
    #[test]
    fn printed_changes_are_cut_and_name_the_untracked_files() {
        let changes = Changes {
            patch: "+a\r\n+b\x1b[2J\n+c\n".to_owned(),
            untracked: vec!["новый.bsl".to_owned()],
        };
        let shown = printed(&changes, 2);
        assert_eq!(
            shown,
            format!(
                "+a\n+b\\x1b[2J\n{}\n{}\n  новый.bsl",
                common::diff_cut(1),
                common::DIFF_UNTRACKED
            )
        );
        let clean = Changes {
            patch: String::new(),
            untracked: Vec::new(),
        };
        assert_eq!(printed(&clean, 2), text::REPL_DIFF_CLEAN);
    }

    /// No `.git`: not a repository. Any `.git` goes on to the `git` lookup (here: not found).
    #[tokio::test]
    async fn without_a_git_entry_it_is_not_a_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let off = CommandSandbox::off();
        let check = || async { start(&mut None, None, root, root, &off, Show::Stat).await };
        assert!(matches!(check().await, Start::NotGit));
        std::fs::create_dir(root.join(".git")).unwrap();
        assert!(matches!(check().await, Start::Error(m) if m == text::REPL_DIFF_NO_GIT));
    }

    fn fake_git(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let git = dir.join(git_program::NAME);
        std::fs::write(&git, "#!/bin/sh\n").unwrap();
        git
    }

    /// A git inside the project or another write root is refused; one elsewhere is absolute.
    #[test]
    fn git_inside_the_project_is_refused_and_one_outside_is_absolute() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        let outside = tmp.path().join("bin");
        fake_git(&project);
        let real = fake_git(&outside);
        let path = |dirs: &[&Path]| std::env::join_paths(dirs).unwrap();

        // A PATH entry in the project, also as a relative one (`.`) and an empty one.
        for dirs in [
            vec![project.as_path(), outside.as_path()],
            vec![Path::new("."), outside.as_path()],
        ] {
            let err = resolve_git(Some(&path(&dirs)), &project, &project, &[]).unwrap_err();
            assert!(err.contains("внутри каталога проекта"), "{err}");
        }
        let empty_first = std::ffi::OsString::from(format!(
            "{}{}",
            if cfg!(windows) { ";" } else { ":" },
            outside.display()
        ));
        assert!(resolve_git(Some(&empty_first), &project, &project, &[]).is_err());

        let found =
            resolve_git(Some(&path(&[outside.as_path()])), &project, &project, &[]).unwrap();
        assert!(found.is_absolute());
        assert_eq!(found, real.canonicalize().unwrap());
        let err = resolve_git(None, &project, &project, &[]).unwrap_err();
        assert_eq!(err, text::REPL_DIFF_NO_GIT);
        // A git in another directory sandboxed commands may write (`[sandbox] writable`,
        // the temp directory) is refused as well.
        let err = resolve_git(
            Some(&path(&[outside.as_path()])),
            &project,
            &project,
            &[tmp.path().join("elsewhere"), outside.clone()],
        )
        .unwrap_err();
        assert!(err.starts_with(text::REPL_DIFF_GIT_IN_WRITE_ROOT), "{err}");
    }
}

#[cfg(test)]
mod console_tests;

#[cfg(test)]
mod real;

#[cfg(test)]
mod settings_tests;
