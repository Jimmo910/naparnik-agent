//! `/diff` with a real git, on every system: a partial clone is not completed from its remote, and the
//! filters and hooks of the repository's settings do not run. The programs the settings name only
//! create a marker file in the test's own temp directory (`MARK`); Git for Windows has the shell
//! for them.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, SystemTime};

use naparnik_core::config::SandboxMode;
use naparnik_core::sandbox::{CommandSandbox, SandboxPolicy};
use naparnik_tools::command::command_sandbox;
use naparnik_tools::git_include::MAX_INCLUDES;
use naparnik_tools::git_settings::{
    KEEP_ENV_SETTING, NO_FETCH_ENV, NO_FETCH_SETTING, NO_HOOKS_SETTING,
};

use super::tests::{git, overrides_of};
use super::{Show, diff_command, diff_text, output_within, resolve_git, text};
#[cfg(unix)]
use {
    super::{Project, Refused, changes, stat},
    naparnik_tools::git_include::TIME_LIMIT,
};

struct Repo {
    tmp: tempfile::TempDir,
    project: PathBuf,
    git: PathBuf,
}

impl Repo {
    /// `project` in `tmp`, which must exist by now.
    fn new(tmp: tempfile::TempDir) -> Self {
        let mut project = tmp.path().join("project");
        // On Windows that would be a path in the `\\?\` form, which `/diff` does not get.
        if cfg!(unix) {
            project = project.canonicalize().unwrap();
        }
        let path = std::env::var_os("PATH");
        let git = resolve_git(path.as_deref(), &project, &project, &[]).unwrap();
        Self { tmp, project, git }
    }

    fn mark(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// What `/diff` runs for `show`, within a time limit.
    async fn diff(&self, show: Show, mark: &Path) -> Output {
        let off = CommandSandbox::off();
        let mut cmd = diff_command(&self.git, &self.project, &off, show)
            .await
            .unwrap();
        cmd.env("MARK", mark);
        finished(cmd).await
    }

    /// `git <options> diff` without anything else `/diff` passes.
    async fn bare_diff(&self, options: &[&str], env: &[(&str, &str)], mark: &Path) -> Output {
        let mut cmd = tokio::process::Command::new(&self.git);
        cmd.args(options)
            .arg("diff")
            .current_dir(&self.project)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("MARK", mark)
            .envs(env.iter().copied());
        finished(cmd).await
    }
}

async fn finished(cmd: tokio::process::Command) -> Output {
    output_within(cmd, Duration::from_secs(60))
        .await
        .expect("git did not finish")
        .unwrap()
}

/// A partial clone with two changed files: git has the old text of `a.txt` and not that of
/// `b.txt`. Its settings name a program for the connection to the remote.
fn partial_clone() -> Repo {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q"]);
    git(&source, &["config", "uploadpack.allowFilter", "true"]);
    git(
        &source,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    fs::write(source.join("a.txt"), "first\n").unwrap();
    fs::write(source.join("b.txt"), "second\n").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-qm", "first"]);
    let clone = ["clone", "-q", "--no-checkout", "--no-local"];
    let from_to = ["--filter=blob:none", "source", "project"];
    git(tmp.path(), &[clone.as_slice(), &from_to].concat());
    let r = Repo::new(tmp);
    // Git fetches this one now, while the remote is the local directory.
    git(&r.project, &["cat-file", "blob", "HEAD:a.txt"]);
    git(&r.project, &["read-tree", "HEAD"]);
    let config = |key: &str, value: &str| git(&r.project, &["config", key, value]);
    config("remote.origin.url", "ssh://example.invalid/source");
    config("core.sshCommand", "touch \"$MARK\"; false");
    fs::write(r.project.join("a.txt"), "first\nadded to a\n").unwrap();
    fs::write(r.project.join("b.txt"), "second\nadded to b\n").unwrap();
    r
}

/// `/diff` reports a missing old text and starts no program to fetch it; a change whose old text
/// is there shows when no other is missing.
#[tokio::test]
async fn missing_objects_of_a_partial_clone_are_not_fetched() {
    let r = partial_clone();
    for (show, name) in [(Show::Patch, "patch"), (Show::Stat, "stat")] {
        let mark = r.mark(name);
        let out = r.diff(show, &mark).await;
        let shown = diff_text(&out);
        assert!(!mark.exists(), "{name}: {shown}");
        assert!(!out.status.success(), "{name}: {shown}");
        assert!(shown.contains(text::REPL_DIFF_FAILED), "{name}: {shown}");
    }
    // Git looks for all the old texts before the first file: with the one it has the change shows.
    git(&r.project, &["update-index", "--assume-unchanged", "b.txt"]);
    let mark = r.mark("present");
    let out = r.diff(Show::Patch, &mark).await;
    let shown = diff_text(&out);
    assert!(out.status.success() && !mark.exists(), "{shown}");
    assert!(shown.contains("+added to a"), "{shown}");
    git(
        &r.project,
        &["update-index", "--no-assume-unchanged", "b.txt"],
    );
    // Each of the two that a git before 2.45.1 knows is enough alone here.
    let refused_fetch = ["-c", "fetch.parallel=-1"];
    let no_protocol = [("GIT_ALLOW_PROTOCOL", "none")];
    let mark = r.mark("alone");
    let refused = r.bare_diff(&refused_fetch, &[], &mark).await;
    let not_allowed = r.bare_diff(&[], &no_protocol, &mark).await;
    for out in [&refused, &not_allowed] {
        let shown = diff_text(out);
        assert!(!out.status.success() && !mark.exists(), "{shown}");
    }
    // Not what git says about the value of the setting.
    let shown = diff_text(&refused);
    assert!(shown.contains(text::REPL_DIFF_MISSING_OBJECTS), "{shown}");
    assert!(!shown.contains("fetch.parallel"), "{shown}");
    // The option reaches `git fetch` whatever the repository says about the environment.
    git(&r.project, &["config", "core.unsetenvvars", UNSET]);
    let mark = r.mark("kept");
    let options = [refused_fetch, ["-c", KEEP_ENV_SETTING]].concat();
    let shown = diff_text(&r.bare_diff(&options, &[], &mark).await);
    assert!(!mark.exists(), "{shown}");
    assert!(shown.contains(text::REPL_DIFF_MISSING_OBJECTS), "{shown}");
    // The program does start when git is not told otherwise.
    let mark = r.mark("control");
    let out = r.bare_diff(&[], &[], &mark).await;
    assert!(mark.exists(), "{}", diff_text(&out));
}

/// The variables `/diff` relies on.
const UNSET: &str = "GIT_NO_LAZY_FETCH,GIT_ALLOW_PROTOCOL,GIT_CONFIG_PARAMETERS";

/// What git starts for `/diff` gets the variables and the options of `/diff`: a filter of the user
/// writes down which it has got.
#[tokio::test]
async fn what_git_starts_gets_the_environment_of_diff() {
    const CLEAN: &str = r#"[filter "own"]
    clean = "echo \"$GIT_NO_LAZY_FETCH,$GIT_ALLOW_PROTOCOL,${GIT_CONFIG_PARAMETERS:+options}\" >\"$MARK\"; cat"
"#;
    let r = changed();
    fs::write(r.project.join(".gitattributes"), "a.txt filter=own\n").unwrap();
    let global = r.mark("global");
    fs::write(&global, CLEAN).unwrap();
    git(&r.project, &["config", "core.unsetenvvars", UNSET]);
    let global = global.to_str().unwrap();
    let got = |mark: &Path| fs::read_to_string(mark).unwrap().trim().to_owned();
    for (show, name) in [(Show::Patch, "patch"), (Show::Stat, "stat")] {
        let off = CommandSandbox::off();
        let mut cmd = diff_command(&r.git, &r.project, &off, show).await.unwrap();
        let mark = r.mark(name);
        cmd.env("GIT_CONFIG_GLOBAL", global).env("MARK", &mark);
        let shown = diff_text(&finished(cmd).await);
        assert!(shown.contains("a.txt"), "{shown}");
        assert_eq!(got(&mark), "1,none,options", "{name}: {shown}");
    }
    // The control: git without `KEEP_ENV_SETTING`, which only Windows reads.
    let env = [NO_FETCH_ENV.as_slice(), &[("GIT_CONFIG_GLOBAL", global)]].concat();
    let mark = r.mark("control");
    r.bare_diff(&["-c", NO_FETCH_SETTING], &env, &mark).await;
    let want = if cfg!(windows) {
        ",,"
    } else {
        "1,none,options"
    };
    assert_eq!(got(&mark), want);
}

/// What `git config` listed becomes options, or a message: a name `-c` cannot carry, a list of
/// another form, a git that failed.
#[test]
fn the_list_of_settings_becomes_options_or_a_message() {
    let printed = |success: bool, stdout: &[u8]| Output {
        status: ended(success),
        stdout: stdout.to_vec(),
        stderr: b"fatal: x\n".to_vec(),
    };
    let parsed = |success, stdout: &[u8]| super::parse_overrides(&printed(success, stdout));
    let options = parsed(
        true,
        b"global\0file:x\0hook.b.command\0local\0file:y\0hook.a.command\0",
    );
    assert_eq!(options.unwrap(), ["-c", "hook.a.enabled=false"]);
    assert_eq!(parsed(true, b"").unwrap(), Vec::<String>::new());
    let err = parsed(true, b"local\0file:y\0hook.a=b.command\nx\0").unwrap_err();
    assert_eq!(err, format!("{} hook.a=b", text::REPL_DIFF_BAD_NAME));
    // A long name is cut.
    let long = format!("local\0file:y\0hook.={}.command\nx\0", "a".repeat(1000));
    let err = parsed(true, long.as_bytes()).unwrap_err();
    let start = format!("{} hook.=", text::REPL_DIFF_BAD_NAME);
    assert_eq!(err, start + &"a".repeat(200 - "hook.=".len()));
    let err = parsed(true, b"local\0").unwrap_err();
    assert_eq!(err, text::REPL_DIFF_BAD_LISTING);
    let err = parsed(false, b"").unwrap_err();
    assert_eq!(err, format!("{} fatal: x", text::REPL_DIFF_CHECK_FAILED));
    // The options every git of `/diff` has are looked for too.
    let err = super::check_overrides(&printed(true, b""), &[]).unwrap_err();
    let first = "core.fsmonitor=false";
    assert_eq!(err, format!("{} {first}", text::REPL_DIFF_NOT_IN_FORCE));
}

/// How a program ends that succeeds or fails.
fn ended(success: bool) -> std::process::ExitStatus {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;
    #[cfg(windows)]
    use std::os::windows::process::ExitStatusExt;
    std::process::ExitStatus::from_raw(if success { 0 } else { 256 })
}

/// Only what git says about the setting, in any language, not a file of that name.
#[test]
fn the_refusal_to_fetch_is_told_from_other_messages() {
    for line in [
        "fatal: fetch.parallel cannot be negative",
        "Schwerwiegend: fetch.parallel kann nicht negativ sein",
    ] {
        assert!(super::refuses_to_fetch(line), "{line}");
    }
    for line in [
        "error: fetch.parallel: cannot stat",
        "error: open(\"fetch.parallel\"): Permission denied",
        "fetch.parallel x",
    ] {
        assert!(!super::refuses_to_fetch(line), "{line}");
    }
}

/// A repository with one committed file that has changed since.
fn changed() -> Repo {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir(&project).unwrap();
    git(&project, &["init", "-q"]);
    fs::write(project.join("a.txt"), "first\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "first"]);
    fs::write(project.join("a.txt"), "first\nadded to a\n").unwrap();
    Repo::new(tmp)
}

/// The settings of a filter `name` that creates `$MARK`, with its `'` and `!` as they are.
fn marking(name: &str) -> String {
    format!("[filter \"{name}\"]\n\tclean = \"touch \\\"$MARK\\\"; cat\"\n")
}

/// Adds `more` to the settings of the repository.
fn add_settings(r: &Repo, more: &str) {
    let config = r.project.join(".git/config");
    let ordinary = fs::read_to_string(&config).unwrap();
    fs::write(&config, ordinary + more).unwrap();
}

/// A filter of the repository's settings does not run, and the change is shown; also the last of
/// several, with names git has to quote.
#[tokio::test]
async fn a_filter_of_the_repository_settings_does_not_run() {
    let r = changed();
    let names: Vec<String> = (0..20).map(|it| format!("it's!имя-{it}")).collect();
    let filters: String = names.iter().map(|name| marking(name)).collect();
    add_settings(&r, &(filters + &marking("last")));
    fs::write(r.project.join(".gitattributes"), "a.txt filter=last\n").unwrap();
    for (show, name) in [(Show::Patch, "patch"), (Show::Stat, "stat")] {
        let mark = r.mark(name);
        let out = r.diff(show, &mark).await;
        let shown = diff_text(&out);
        assert!(out.status.success(), "{name}: {shown}");
        assert!(shown.contains("a.txt"), "{name}: {shown}");
        assert!(!mark.exists(), "{name}: {shown}");
    }
    let mark = r.mark("control");
    let out = r.bare_diff(&[], &[], &mark).await;
    assert!(mark.exists(), "{}", diff_text(&out));
}

/// Only microsoft/git would start the program; no git of the tests does.
#[tokio::test]
async fn a_repository_with_virtual_files_is_refused() {
    let r = changed();
    git(&r.project, &["config", "core.virtualfilesystem", "x"]);
    let off = CommandSandbox::off();
    for show in [Show::Patch, Show::Stat, Show::Untracked] {
        let refused = diff_command(&r.git, &r.project, &off, show).await;
        let err = refused.expect_err("not refused");
        assert_eq!(err, text::REPL_DIFF_VIRTUAL_FILES);
    }
}

#[test]
fn an_unidentified_disk_message_explains_how_to_view_the_diff() {
    let original = format!("~/{}shared.cfg", "other/".repeat(40));
    let path = PathBuf::from("store/config");
    let include = super::SettingsError::UnknownIncludeDisk {
        file: original,
        path: path.clone(),
    };
    let message = super::refusal(&include);
    for part in ["include", "shared.cfg"] {
        assert!(message.contains(part), "{message}");
    }
    for error in [include, super::SettingsError::UnknownDisk(path)] {
        let message = super::refusal(&error);
        for part in [
            "локальный ли это диск",
            "Включите песочницу",
            "git diff",
            "store/config",
        ] {
            assert!(message.contains(part), "{message}");
        }
        assert!(!message.contains("сетев"), "{message}");
    }
}

#[test]
fn disk_messages_keep_the_file_name_at_the_end_of_a_long_path() {
    let path = format!("{}shared.cfg", "store/".repeat(40));
    for error in [
        super::SettingsError::Network(PathBuf::from(&path)),
        super::SettingsError::UnknownDisk(PathBuf::from(&path)),
        super::SettingsError::Include(path),
    ] {
        let message = super::refusal(&error);
        assert!(message.contains("shared.cfg"), "{message}");
    }
}

#[test]
fn a_network_refusal_explains_how_to_view_the_diff() {
    for error in [
        super::SettingsError::Network(PathBuf::from("store/config")),
        super::SettingsError::Include("store/config".to_owned()),
    ] {
        let message = super::refusal(&error);
        for part in [
            "сетевом диске",
            "Включите песочницу",
            "git diff",
            "store/config",
        ] {
            assert!(message.contains(part), "{message}");
        }
    }
}

/// The refusal of `/diff` in `r` to include `file`.
async fn refuses_include(r: &Repo, file: &str) {
    let off = CommandSandbox::off();
    for show in [Show::Patch, Show::Stat, Show::Untracked] {
        let refused = diff_command(&r.git, &r.project, &off, show).await;
        let err = refused.expect_err("not refused");
        assert_eq!(err, format!("{} {file}", text::REPL_DIFF_INCLUDE));
    }
}

/// Without a sandbox, whether the file is there or not and whether the condition holds or not. The
/// last one is outside, and what it includes is in the project.
#[tokio::test]
async fn an_included_file_in_the_project_is_refused() {
    let r = changed();
    fs::write(r.project.join("shared"), "[core]\n\tabbrev = 12\n").unwrap();
    let nested = "[include]\n\tpath = project/shared\n";
    fs::write(r.mark("nested"), nested).unwrap();
    for (key, file, refused) in [
        ("include.path", "../shared", "../shared"),
        ("include.path", "none", "none"),
        ("includeIf.onbranch:none.path", "../shared", "../shared"),
        ("include.path", "../../nested", "project/shared"),
        (
            "includeIf.onbranch:none.path",
            "../../nested",
            "project/shared",
        ),
    ] {
        git(&r.project, &["config", key, file]);
        refuses_include(&r, refused).await;
        git(&r.project, &["config", "--unset", key]);
    }
    let out = r.diff(Show::Stat, &r.mark("none")).await;
    assert!(out.status.success(), "{}", diff_text(&out));
}

/// Whether the condition holds or not, and also when the file is not there. Its filter is switched
/// off like one of the repository.
#[tokio::test]
async fn an_included_file_outside_of_the_project_is_accepted() {
    let r = changed();
    fs::write(r.project.join(".gitattributes"), "a.txt filter=own\n").unwrap();
    let shared = r.mark("shared");
    fs::write(&shared, marking("own")).unwrap();
    let shared = shared.to_str().unwrap();
    for (at, (key, file, has_filter)) in [
        ("include.path", shared, true),
        ("include.path", "../../shared", true),
        ("includeIf.onbranch:none.path", shared, true),
        ("include.path", "../../none", false),
    ]
    .into_iter()
    .enumerate()
    {
        git(&r.project, &["config", key, file]);
        for (show, name) in [(Show::Patch, "patch"), (Show::Stat, "stat")] {
            let mark = r.mark(&format!("{name}-{at}"));
            let out = r.diff(show, &mark).await;
            let shown = diff_text(&out);
            assert!(out.status.success(), "{key} {file}: {shown}");
            assert!(shown.contains("a.txt"), "{key} {file}: {shown}");
            assert!(!mark.exists(), "{key} {file}: {shown}");
        }
        let off = CommandSandbox::off();
        let cmd = diff_command(&r.git, &r.project, &off, Show::Stat).await;
        let cmd = cmd.unwrap();
        let mut args = cmd.as_std().get_args();
        let is_off = args.any(|arg| arg == "filter.own.clean=");
        assert_eq!(is_off, has_filter, "{key} {file}");
        git(&r.project, &["config", "--unset", key]);
    }
    git(&r.project, &["config", "include.path", shared]);
    let mark = r.mark("control");
    let out = r.bare_diff(&[], &[], &mark).await;
    assert!(mark.exists(), "{}", diff_text(&out));
}

/// Without a sandbox too: what commands may write in a session with one, and the data of the program.
#[tokio::test]
async fn an_included_file_in_a_closed_directory_is_refused() {
    let r = changed();
    let dir = r.mark("dir");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("shared"), "[core]\n\tabbrev = 12\n").unwrap();
    let writable = SandboxPolicy {
        write_roots: vec![dir.clone()],
        ..SandboxPolicy::default()
    };
    let data = SandboxPolicy {
        data_dir: dir,
        ..SandboxPolicy::default()
    };
    for file in ["../../dir/shared", "../../dir/none"] {
        git(&r.project, &["config", "include.path", file]);
        let refused = format!("{} {file}", text::REPL_DIFF_INCLUDE);
        for (policy, expected) in [
            (SandboxPolicy::default(), None),
            (writable.clone(), Some(&refused)),
            (data.clone(), Some(&refused)),
        ] {
            let off = command_sandbox(SandboxMode::Off, policy);
            let made = diff_command(&r.git, &r.project, &off, Show::Stat).await;
            assert_eq!(made.err().as_ref(), expected, "{file}");
        }
    }
}

/// The same file twice counts twice, and none of them has to be there.
#[tokio::test]
async fn too_many_includes_are_refused() {
    let r = changed();
    let include = "[include]\n\tpath = ../../none\n";
    add_settings(&r, &include.repeat(MAX_INCLUDES));
    let off = CommandSandbox::off();
    let made = diff_command(&r.git, &r.project, &off, Show::Stat).await;
    assert_eq!(made.err(), None);
    add_settings(&r, include);
    let made = diff_command(&r.git, &r.project, &off, Show::Stat).await;
    assert_eq!(made.err(), Some(text::many_includes()));
}

/// The questions about the included files have a time limit of their own. A git that does not answer
/// one is a refusal with that limit, for the patch and for the summary, and no change is shown.
/// Unix only because the stand-in needs sh to forward git's arguments intact and exec sleep.
#[cfg(unix)]
#[tokio::test]
async fn a_slow_answer_about_an_included_file_shows_no_changes() {
    let r = changed();
    fs::write(r.mark("shared"), "").unwrap();
    git(&r.project, &["config", "include.path", "../../shared"]);
    // It sleeps on that question and passes everything else to git.
    let slow = r.mark("git-of-the-test");
    let script = "#!/bin/sh\n\
        for arg; do\n  [ \"$arg\" = --no-includes ] && exec sleep 30\ndone\n\
        exec git \"$@\"\n";
    naparnik_testkit::write_executable(&slow, script).unwrap();
    let off = CommandSandbox::off();
    let of = Project {
        path: None,
        cwd: &r.project,
        root: &r.project,
        sandbox: &off,
        limit: Duration::from_secs(60),
    };
    assert_eq!(TIME_LIMIT, Duration::from_secs(3));
    let expected =
        Refused::Error("Напарник не успел проверить подключённые файлы настроек git за 3 с".into());
    let (mut for_patch, mut for_summary) = (Some(slow.clone()), Some(slow));
    // Both at once: the test takes one limit, not two.
    let start = std::time::Instant::now();
    let (patch, summary) = tokio::join!(changes(&mut for_patch, &of), stat(&mut for_summary, &of));
    let elapsed = start.elapsed();
    // Allow for the preliminary git calls, but not the stand-in's full 30 seconds.
    assert!(
        (TIME_LIMIT..Duration::from_secs(25)).contains(&elapsed),
        "{elapsed:?}"
    );
    assert_eq!(patch, Err(expected.clone()));
    assert_eq!(summary, Err(expected));
}

/// The other name may be anywhere, here in the project.
#[tokio::test]
async fn an_included_file_with_another_name_is_refused() {
    let r = changed();
    let (shared, other) = (r.mark("shared"), r.project.join("notes"));
    fs::write(&shared, "[core]\n\tabbrev = 12\n").unwrap();
    git(&r.project, &["config", "include.path", "../../shared"]);
    let off = CommandSandbox::off();
    let made = diff_command(&r.git, &r.project, &off, Show::Stat).await;
    assert_eq!(made.err(), None);
    fs::hard_link(&shared, &other).unwrap();
    let made = diff_command(&r.git, &r.project, &off, Show::Stat).await;
    let err = made.expect_err("not refused");
    assert!(err.starts_with(text::REPL_DIFF_SHARED_SETTINGS), "{err}");
}

/// Without a sandbox: what is written to a file by one of its names is there by the other too.
#[tokio::test]
async fn settings_with_another_name_are_refused() {
    let r = changed();
    let other = r.project.join("notes");
    fs::hard_link(r.project.join(".git/config"), &other).unwrap();
    let off = CommandSandbox::off();
    for show in [Show::Patch, Show::Stat, Show::Untracked] {
        let refused = diff_command(&r.git, &r.project, &off, show).await;
        let err = refused.expect_err("not refused");
        assert!(err.starts_with(text::REPL_DIFF_SHARED_SETTINGS), "{err}");
    }
    fs::remove_file(&other).unwrap();
    let out = r.diff(Show::Stat, &r.mark("none")).await;
    let shown = diff_text(&out);
    assert!(out.status.success() && shown.contains("a.txt"), "{shown}");
}

/// Without a sandbox git works with the directories that were checked. The other one is the same
/// repository with a filter in its settings.
#[tokio::test]
async fn a_common_directory_that_appears_after_the_check_is_not_used() {
    let r = changed();
    fs::write(r.project.join(".gitattributes"), "a.txt filter=own\n").unwrap();
    let store = r.mark("store");
    let clone = ["clone", "-q", "--bare", ".", store.to_str().unwrap()];
    git(&r.project, &clone);
    git(&store, &["config", "core.bare", "false"]);
    let config = store.join("config");
    let ordinary = fs::read_to_string(&config).unwrap();
    fs::write(&config, ordinary + &marking("own")).unwrap();
    let off = CommandSandbox::off();
    let started = diff_command(&r.git, &r.project, &off, Show::Patch).await;
    let mut cmd = started.unwrap();
    fs::write(r.project.join(".git/commondir"), "../../store\n").unwrap();
    let mark = r.mark("checked");
    cmd.env("MARK", &mark);
    let out = finished(cmd).await;
    let shown = diff_text(&out);
    assert!(out.status.success() && !mark.exists(), "{shown}");
    assert!(shown.contains("+added to a"), "{shown}");
    let mark = r.mark("control");
    let out = r.bare_diff(&[], &[], &mark).await;
    assert!(mark.exists(), "{}", diff_text(&out));
}

/// Without a sandbox: git is told to read a file that is not there.
#[tokio::test]
async fn settings_of_a_work_tree_that_git_would_read_have_to_be_there() {
    let r = changed();
    git(&r.project, &["config", "extensions.worktreeConfig", "true"]);
    let off = CommandSandbox::off();
    for show in [Show::Patch, Show::Stat, Show::Untracked] {
        let refused = diff_command(&r.git, &r.project, &off, show).await;
        let err = refused.expect_err("not refused");
        assert!(err.starts_with(text::REPL_DIFF_NO_WORKTREE_FILE), "{err}");
        assert!(err.ends_with("config.worktree"), "{err}");
    }
    fs::write(r.project.join(".git/config.worktree"), "").unwrap();
    let out = r.diff(Show::Stat, &r.mark("none")).await;
    let shown = diff_text(&out);
    assert!(out.status.success() && shown.contains("a.txt"), "{shown}");
}

/// As for a plain git, whether the project lies in that directory or not.
#[tokio::test]
async fn the_work_tree_is_the_one_the_repository_names() {
    let r = changed();
    let tree = r.mark("tree");
    fs::create_dir(&tree).unwrap();
    for dir in [tree.as_path(), r.tmp.path()] {
        fs::write(dir.join("a.txt"), "first\nadded elsewhere\n").unwrap();
        let dir = dir.to_str().unwrap();
        git(&r.project, &["config", "core.worktree", dir]);
        let out = r.diff(Show::Patch, &r.mark("none")).await;
        let shown = diff_text(&out);
        assert!(shown.contains("+added elsewhere"), "{dir}: {shown}");
    }
}

/// More names than git is sure to keep are a refusal.
#[tokio::test]
async fn too_many_names_are_refused() {
    let r = changed();
    let filters: String = (0..200).map(|it| marking(&format!("name-{it}"))).collect();
    add_settings(&r, &filters);
    let off = CommandSandbox::off();
    for show in [Show::Patch, Show::Stat, Show::Untracked] {
        let refused = diff_command(&r.git, &r.project, &off, show).await;
        assert_eq!(
            refused.expect_err("not refused"),
            text::REPL_DIFF_TOO_MANY_NAMES
        );
    }
}

/// The second list shows what git has taken: the options of `/diff` are all there. Far more than
/// `/diff` passes are not all taken on Windows, and that is noticed.
#[tokio::test]
async fn an_option_git_has_not_taken_is_a_refusal() {
    let r = changed();
    let off = CommandSandbox::off();
    let taken = overrides_of(&r.git, &r.project, &off).await;
    assert_eq!(taken, Ok(Vec::new()));
    let quotes = "'".repeat(60);
    let options: Vec<String> = (0..160)
        .flat_map(|it| ["-c".to_owned(), format!("filter.{quotes}{it}.clean=")])
        .collect();
    let list = super::overrides_command(&r.git, &r.project, &off, &options).unwrap();
    let checked = super::check_overrides(&finished(list).await, &options);
    if cfg!(windows) {
        let err = checked.expect_err("not refused");
        assert!(err.starts_with(text::REPL_DIFF_NOT_IN_FORCE), "{err}");
    } else {
        assert_eq!(checked, Ok(()));
    }
}

/// `/diff` refuses a repository with a filter or a hook whose name is not UTF-8.
#[tokio::test]
async fn a_name_that_is_not_utf_8_is_refused() {
    let r = changed();
    let config = r.project.join(".git/config");
    let ordinary = fs::read(&config).unwrap();
    let with = |section: &[u8], settings: &[u8]| {
        fs::write(&config, [ordinary.as_slice(), section, settings].concat()).unwrap();
    };
    let off = CommandSandbox::off();
    let clean = b"\tclean = \"touch \\\"$MARK\\\"; cat\"\n";
    let hook = b"\tevent = post-index-change\n\tcommand = \"touch \\\"$MARK\\\"; true\"\n";
    let cases: [(&[u8], &[u8]); 4] = [
        (b"[hook \"\xff\"]\n", hook),
        (b"[hook \"a\xffb\"]\n", hook),
        (b"[filter \"a\xffb\"]\n", clean),
        (b"[filter \"\xff\"]\n", clean),
    ];
    for (section, settings) in cases {
        with(section, settings);
        for show in [Show::Patch, Show::Stat, Show::Untracked] {
            let refused = diff_command(&r.git, &r.project, &off, show).await;
            let err = refused.expect_err("not refused");
            assert!(err.starts_with(text::REPL_DIFF_BAD_NAME), "{err}");
        }
    }
    // The last of them is a filter that works.
    fs::write(r.project.join(".gitattributes"), b"a.txt filter=\xff\n").unwrap();
    let mark = r.mark("control");
    let out = r.bare_diff(&[], &[], &mark).await;
    assert!(mark.exists(), "{}", diff_text(&out));
}

/// Stands for git-lfs: a clean filter of the user that runs the extensions the settings name, those
/// of the repository too. It creates `$MARK.filter`, the extension `$MARK.extension`.
const LFS: &str = "touch \"$MARK.filter\"\n\
    git config --includes -l | sed -n 's/^lfs\\.extension\\.[^.]*\\.clean=//p' |\n\
    while read -r extension; do sh -c \"$extension\" </dev/null; done\n\
    cat\n";

/// The options `/diff` makes for a user with the settings `global`.
async fn options_for(r: &Repo, global: &Path) -> Vec<String> {
    let off = CommandSandbox::off();
    let mut list = super::overrides_command(&r.git, &r.project, &off, &[]).unwrap();
    list.env("GIT_CONFIG_GLOBAL", global);
    super::parse_overrides(&finished(list).await).unwrap()
}

/// Whether the filter of [`LFS`] and an extension ran in `/diff` with `options`.
async fn ran(r: &Repo, global: &Path, options: &[String], name: &str) -> [bool; 2] {
    let mut cmd = super::plain_diff_command(&r.git, &r.project, options, Show::Patch);
    cmd.env("GIT_CONFIG_GLOBAL", global)
        .env("MARK", r.mark(name));
    let out = finished(cmd).await;
    let shown = diff_text(&out);
    assert!(out.status.success(), "{name}: {shown}");
    assert!(shown.contains("+added to a"), "{name}: {shown}");
    ["filter", "extension"].map(|end| r.mark(&format!("{name}.{end}")).exists())
}

/// The user's filter runs, and does not in a repository that sets extensions of git-lfs.
#[tokio::test]
async fn an_extension_of_git_lfs_in_the_repository_does_not_run() {
    let r = changed();
    fs::write(r.project.join(".gitattributes"), "a.txt filter=lfs\n").unwrap();
    let script = r.mark("lfs.sh");
    fs::write(&script, LFS).unwrap();
    let global = r.mark("global");
    // A backslash of a Windows path would be an escape there.
    let script = script.display().to_string().replace('\\', "/");
    let filter = format!("[filter \"lfs\"]\n\tclean = sh '{script}'\n");
    fs::write(&global, filter).unwrap();
    let options = options_for(&r, &global).await;
    assert_eq!(ran(&r, &global, &options, "own").await, [true, false]);

    let command = "touch \"$MARK.extension\"";
    let in_a_value = format!("first\nlfs.extension.x.clean={command}");
    for (key, value) in [
        ("lfs.extension.x.clean", command),
        ("some.text", in_a_value.as_str()),
    ] {
        git(&r.project, &["config", key, value]);
        let options = options_for(&r, &global).await;
        assert_eq!(ran(&r, &global, &options, key).await, [false, false]);
        let control = format!("{key}-control");
        assert_eq!(ran(&r, &global, &[], &control).await, [true, true]);
        git(&r.project, &["config", "--unset", key]);
    }
}

/// A hook of the repository's settings (git 2.54 and later) is not a file, so `core.hooksPath`
/// does not switch it off. `git diff` may write the index, and that has a hook.
#[tokio::test]
async fn a_hook_of_the_repository_settings_does_not_run() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    fs::create_dir(&project).unwrap();
    git(&project, &["init", "-q"]);
    let file = project.join("a.txt");
    fs::write(&file, "first\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "first"]);
    let r = Repo::new(tmp);
    let config = |key: &str, value: &str| git(&r.project, &["config", key, value]);
    config("hook.mark.event", "post-index-change");
    config("hook.mark.command", "touch \"$MARK\"; true");
    // The same text with another time: git then refreshes the index.
    let touch = |hours: u64| {
        let time = SystemTime::now() - Duration::from_secs(hours * 3600);
        let file = fs::File::options().write(true).open(&file).unwrap();
        file.set_modified(time).unwrap();
    };
    for (hours, show, name) in [(1, Show::Patch, "patch"), (2, Show::Stat, "stat")] {
        touch(hours);
        let mark = r.mark(name);
        let out = r.diff(show, &mark).await;
        let shown = diff_text(&out);
        assert!(out.status.success(), "{name}: {shown}");
        assert!(!mark.exists(), "{name}: {shown}");
    }
    touch(3);
    let mark = r.mark("control");
    let options = ["-c", NO_HOOKS_SETTING];
    let out = r.bare_diff(&options, &[], &mark).await;
    assert!(out.status.success(), "{}", diff_text(&out));
    if !mark.exists() {
        let _ = writeln!(
            std::io::stderr(),
            "not proven: this git runs no hooks of the settings"
        );
    }
}
