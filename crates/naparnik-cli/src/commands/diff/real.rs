//! `/diff` against a real repository and the real sandbox of this OS.
//! Each test makes its own repository in a temp directory; the programs its config names only
//! create marker files in the test's own temp directories (named by the test through `MARK`).
#![cfg(any(target_os = "macos", target_os = "linux"))]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use naparnik_core::config::{Dirs, SandboxMode, SandboxSettings};
use naparnik_core::sandbox::{CommandSandbox, PolicyInputs, SandboxPolicy};

use super::tests::{git, overrides_of};
use super::*;

struct Repo {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    project: PathBuf,
    git: PathBuf,
}

/// A repository with one committed file, then a clean filter in its config (applied to every
/// file by `.gitattributes`) that touches `$MARK`, and the file changed: `git diff` runs the
/// filter on it.
fn repo() -> Repo {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    for dir in [
        &project,
        &base.join("outside"),
        &base.join("home"),
        &base.join("tmp"),
    ] {
        fs::create_dir_all(dir).unwrap();
    }
    git(&project, &["init", "-q"]);
    fs::write(project.join("a.txt"), "one\n").unwrap();
    git(&project, &["add", "a.txt"]);
    git(&project, &["commit", "-qm", "first"]);
    let config = project.join(".git/config");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str("[filter \"mark\"]\n\tclean = \"touch \\\"$MARK\\\"; cat\"\n");
    fs::write(&config, text).unwrap();
    fs::write(project.join(".gitattributes"), "* filter=mark\n").unwrap();
    fs::write(project.join("a.txt"), "one\ntwo, longer\n").unwrap();
    let path = std::env::var_os("PATH");
    let git = resolve_git(path.as_deref(), &project, &project, &[]).unwrap();
    Repo {
        _tmp: tmp,
        base,
        project,
        git,
    }
}

/// `/diff stat` of `project`, started as the line dialogue starts it.
async fn start_stat(path: Option<&OsStr>, project: &Path, sandbox: &CommandSandbox) -> Start {
    start(&mut None, path, project, project, sandbox, Show::Stat).await
}

/// The real sandbox of this OS for the repository's project (`None` with a visible skip line
/// when it does not work here).
fn sandbox(r: &Repo, test: &str) -> Option<CommandSandbox> {
    sandbox_in(&r.base, &r.project, test)
}

/// [`sandbox`] for `project` with the home `<base>/home` and the temp directory `<base>/tmp`.
fn sandbox_in(base: &Path, project: &Path, test: &str) -> Option<CommandSandbox> {
    let home = base.join("home");
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    naparnik_core::sandbox::create_program_dirs(&dirs).unwrap();
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: project,
        home: Some(&home),
        dirs: &dirs,
        protected_files: &[],
        temp_dir: &base.join("tmp"),
        settings: &SandboxSettings::default(),
    });
    let sandbox = naparnik_tools::command::command_sandbox(SandboxMode::Required, policy);
    if sandbox.is_active() {
        Some(sandbox)
    } else {
        // With NAPARNIK_REQUIRE_SANDBOX_TESTS=1 (check runs that must have a sandbox) a skip
        // is a failure.
        let required = std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_some_and(|v| v == "1");
        assert!(!required, "{test}: {}", sandbox.status_line());
        let _ = writeln!(
            std::io::stderr(),
            "skipped: no sandbox ({test}: {})",
            sandbox.status_line()
        );
        None
    }
}

async fn run(mut cmd: tokio::process::Command, mark: &Path) -> std::process::Output {
    cmd.env("MARK", mark).output().await.unwrap()
}

/// The repository's filter runs neither with the sandbox nor without it (its driver is switched
/// off by name), and `/diff` still shows the change. The same command without the overrides does
/// run it (what [`filter_overrides`] stops).
#[tokio::test]
async fn a_repository_filter_does_not_run() {
    let r = repo();
    let Some(sandbox) = sandbox(&r, "a_repository_filter_does_not_run") else {
        return;
    };
    // The summary and the patch are started the same way.
    for (show, name) in [(Show::Stat, "stat"), (Show::Patch, "patch")] {
        let mark = r.base.join(format!("outside/sandboxed-{name}"));
        let cmd = diff_command(&r.git, &r.project, &sandbox, show)
            .await
            .unwrap();
        let out = run(cmd, &mark).await;
        let shown = diff_text(&out);
        assert!(out.status.success(), "{shown}");
        assert!(shown.contains("a.txt"), "{shown}");
        assert!(!mark.exists(), "{shown}");

        let plain = r.base.join(format!("outside/plain-{name}"));
        let cmd = diff_command(&r.git, &r.project, &CommandSandbox::off(), show)
            .await
            .unwrap();
        let out = run(cmd, &plain).await;
        let shown = diff_text(&out);
        assert!(out.status.success(), "{shown}");
        assert!(shown.contains("a.txt"), "{shown}");
        assert!(!plain.exists(), "{shown}");
    }

    let without = r.base.join("outside/without-overrides");
    let out = run(
        plain_diff_command(&r.git, &r.project, &[], Show::Stat),
        &without,
    )
    .await;
    assert!(out.status.success(), "{}", diff_text(&out));
    assert!(
        without.exists(),
        "the filter does not run even without the overrides"
    );
}

/// The driver names [`filter_overrides`] switches off: those of the repository's config (also
/// through an include), not those of the user's global config; one with `=` is refused.
#[tokio::test]
async fn filter_overrides_name_the_repository_drivers() {
    let r = repo();
    let config = r.project.join(".git/config");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str("[include]\n\tpath = extra\n");
    fs::write(&config, text).unwrap();
    fs::write(
        r.project.join(".git/extra"),
        "[filter \"in.cluded\"]\n\tprocess = x\n",
    )
    .unwrap();
    let off = CommandSandbox::off();
    let overrides = overrides_of(&r.git, &r.project, &off).await.unwrap();
    let expected: Vec<String> = ["mark", "in.cluded"]
        .iter()
        .flat_map(|d| {
            ["clean=", "smudge=", "process=", "required=false"]
                .map(|k| ["-c".to_owned(), format!("filter.{d}.{k}")])
        })
        .flatten()
        .collect();
    assert_eq!(overrides, expected);
    fs::write(
        r.project.join(".git/extra"),
        "[filter \"a=b\"]\n\tclean = x\n",
    )
    .unwrap();
    let err = overrides_of(&r.git, &r.project, &off).await.unwrap_err();
    assert!(err.starts_with(text::REPL_DIFF_BAD_NAME), "{err}");
}

/// Under the sandbox `/diff` follows any include of the repository; without it one of a file in the
/// project is a refusal.
#[tokio::test]
async fn an_include_in_the_project_is_followed_under_the_sandbox_only() {
    let r = repo();
    let extra = "[filter \"extra\"]\n\tclean = false\n";
    fs::write(r.project.join(".git/extra"), extra).unwrap();
    git(&r.project, &["config", "include.path", "extra"]);
    let is_followed = |overrides: Vec<String>| {
        let off = "filter.extra.clean=".to_owned();
        assert!(overrides.contains(&off), "{overrides:?}");
    };
    let off = CommandSandbox::off();
    is_followed(overrides_of(&r.git, &r.project, &off).await.unwrap());
    let refused = diff_command(&r.git, &r.project, &off, Show::Stat).await;
    let err = refused.expect_err("not refused");
    assert_eq!(err, format!("{} extra", text::REPL_DIFF_INCLUDE));
    let test = "an_include_in_the_project_is_followed_under_the_sandbox_only";
    let Some(sandbox) = sandbox(&r, test) else {
        return;
    };
    is_followed(overrides_of(&r.git, &r.project, &sandbox).await.unwrap());
    let cmd = diff_command(&r.git, &r.project, &sandbox, Show::Stat).await;
    let out = run(cmd.unwrap(), &r.base.join("outside/mark")).await;
    let shown = diff_text(&out);
    assert!(out.status.success() && shown.contains("a.txt"), "{shown}");
}

/// Without a sandbox `/diff` refuses a repository whose config is a link.
#[tokio::test]
async fn without_a_sandbox_a_linked_config_is_refused() {
    let r = repo();
    let config = r.project.join(".git/config");
    let target = r.base.join("outside/config");
    fs::rename(&config, &target).unwrap();
    std::os::unix::fs::symlink(&target, &config).unwrap();
    let off = CommandSandbox::off();
    let refused = diff_command(&r.git, &r.project, &off, Show::Stat).await;
    let err = refused.expect_err("not refused");
    let expected = format!("{} {}", text::REPL_DIFF_LINKED_SETTINGS, config.display());
    assert_eq!(err, expected);
}

/// With the sandbox active the `git config` of [`filter_overrides`] runs under it (the
/// command starts the sandbox program, not git) and still lists the repository's drivers.
#[tokio::test]
async fn filter_overrides_run_under_the_sandbox() {
    let r = repo();
    let Some(sandbox) = sandbox(&r, "filter_overrides_run_under_the_sandbox") else {
        return;
    };
    let cmd = overrides_command(&r.git, &r.project, &sandbox, &[]).unwrap();
    assert_ne!(cmd.as_std().get_program(), r.git.as_os_str());
    let plain = overrides_command(&r.git, &r.project, &CommandSandbox::off(), &[]).unwrap();
    assert_eq!(plain.as_std().get_program(), r.git.as_os_str());
    let overrides = overrides_of(&r.git, &r.project, &sandbox).await.unwrap();
    assert!(
        overrides.contains(&"filter.mark.clean=".to_owned()),
        "{overrides:?}"
    );
}

/// The config of a repository a sandboxed command created, written by the test into
/// `<base>/tmp/forged` (a write root, so the command sees it also where the sandbox has its own
/// `/tmp` and the test's directory is in the host's) and copied by the command: every way
/// `git diff` could run a program, each touching its own `$MARK.<name>`.
const FORGED_CONFIG: &str = r#"[core]
	fsmonitor = "touch \"$MARK.fsmonitor\"; false"
	hooksPath = hooksdir
[filter "mark"]
	clean = "touch \"$MARK.filter\"; cat"
	smudge = "touch \"$MARK.smudge\"; cat"
	required = true
[diff "mark"]
	textconv = "touch \"$MARK.textconv\"; cat"
	command = "touch \"$MARK.diffcmd\"; true"
[diff]
	external = "touch \"$MARK.external\"; true"
"#;

/// The submodule's own filter.
const FORGED_SUB_CONFIG: &str = r#"[filter "submark"]
	clean = "touch \"$MARK.subfilter\"; cat"
"#;

/// Makes the repository: a committed file and a committed submodule, then the forged config,
/// attributes and hooks, then both files changed (no git runs after the config is in place;
/// the submodule's file keeps its size, so `git status` in it has to read it through the
/// filter).
const FORGE_SCRIPT: &str = r#"set -e
G="git -c user.name=t -c user.email=t@example.com -c commit.gpgsign=false"
git init -q
printf 'one\n' > a.txt
mkdir sub
cd sub
git init -q
printf 'one\n' > s.txt
$G add s.txt
$G commit -qm s
cd ..
$G add a.txt sub
$G commit -qm first
cat "$FORGED/config" >> .git/config
cat "$FORGED/sub-config" >> sub/.git/config
mkdir -p .git/info sub/.git/info hooksdir
printf '* filter=mark diff=mark\n' > .git/info/attributes
printf '* filter=submark\n' > sub/.git/info/attributes
for h in post-index-change pre-commit reference-transaction; do
  cp "$FORGED/hook" ".git/hooks/$h"
  cp "$FORGED/hook" "hooksdir/$h"
done
chmod +x .git/hooks/* hooksdir/*
printf 'one\ntwo\n' > a.txt
printf 'two\n' > sub/s.txt
"#;

/// A bare repository planted at the project root next to an empty (broken) `.git`, its
/// work tree the root, with one committed file, then the forged config, attributes and hooks
/// (after the commit, so forging runs none of them) and the file changed. Git without
/// `safe.bareRepository=explicit` takes the root for the repository and runs what its config
/// names.
const FORGE_BARE_SCRIPT: &str = r#"set -e
G="git -c user.name=t -c user.email=t@example.com -c commit.gpgsign=false"
mkdir .git
git init -q --bare .
git config -f config core.bare false
git config -f config core.worktree "$PWD"
printf 'one\n' > a.txt
$G add a.txt
$G commit -qm first
cat "$FORGED/config" >> config
mkdir -p info hooksdir
printf '* filter=mark diff=mark\n' > info/attributes
for h in post-index-change pre-commit reference-transaction; do
  cp "$FORGED/hook" "hooks/$h"
  cp "$FORGED/hook" "hooksdir/$h"
done
chmod +x hooks/* hooksdir/*
printf 'one\ntwo\n' > a.txt
"#;

/// `sh -c FORGE_SCRIPT` in `project` (under `sandbox` when given): (success, output).
fn forge(base: &Path, project: &Path, sandbox: Option<&CommandSandbox>) -> (bool, String) {
    forge_with(FORGE_SCRIPT, base, project, sandbox)
}

/// `sh -c script` in `project` (under `sandbox` when given): (success, output).
fn forge_with(
    script: &str,
    base: &Path,
    project: &Path,
    sandbox: Option<&CommandSandbox>,
) -> (bool, String) {
    let argv = ["sh", "-c", script].map(str::to_owned);
    let argv = match sandbox.map(|s| s.prepare(&argv)) {
        None => argv.to_vec(),
        Some(Prepared::Wrapped(wrapped)) => wrapped,
        Some(_) => panic!("the sandbox did not wrap the command"),
    };
    let out = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(project)
        .env("HOME", base.join("home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("FORGED", base.join("tmp/forged"))
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

/// The `$MARK.*` files in `dir` (sorted).
fn marks(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("mark."))
        .collect();
    names.sort();
    names
}

/// On Linux a sandboxed command may create a `.git` where there was none
/// (nothing is mounted for a missing one). Its config then names a program for every way
/// `git diff` could start one: fsmonitor, hooks (in `.git/hooks` and a `core.hooksPath`), a
/// required clean filter, textconv, an external diff driver, `diff.external`, and a submodule
/// with its own filter. `/diff` runs none of them, with the sandbox and without it; the markers
/// would land in the sandbox's temp directory (a write root), so only `/diff` itself can keep
/// them away. On macOS the command cannot create the `.git` (checked), so the test makes the
/// same repository itself. The project root is found by the file system alone
/// (`find_project_root`), so finding it runs nothing either.
#[tokio::test]
async fn a_repository_a_command_created_runs_nothing_from_its_config() {
    let test = "a_repository_a_command_created_runs_nothing_from_its_config";
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    let forged = base.join("tmp/forged");
    for dir in [&project, &forged, &base.join("home"), &base.join("tmp")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(forged.join("config"), FORGED_CONFIG).unwrap();
    fs::write(forged.join("sub-config"), FORGED_SUB_CONFIG).unwrap();
    fs::write(forged.join("hook"), "#!/bin/sh\ntouch \"$MARK.hook\"\n").unwrap();
    let Some(sandbox) = sandbox_in(&base, &project, test) else {
        return;
    };
    let (created, out) = forge(&base, &project, Some(&sandbox));
    if cfg!(target_os = "macos") {
        assert!(!created, "{out}");
        assert!(fs::symlink_metadata(project.join(".git")).is_err(), "{out}");
        let (ok, out) = forge(&base, &project, None);
        assert!(ok, "{out}");
    } else {
        assert!(created, "{out}");
    }
    assert!(project.join(".git/config").is_file());
    assert_eq!(
        naparnik_core::config::find_project_root(&project.join("sub")),
        project.join("sub")
    );
    let path = std::env::var_os("PATH");
    let git = resolve_git(path.as_deref(), &project, &project, &[]).unwrap();
    let mark = base.join("tmp/mark");
    for (name, sandbox) in [("sandboxed", &sandbox), ("plain", &CommandSandbox::off())] {
        let mut cmd = match start_stat(path.as_deref(), &project, sandbox).await {
            Start::Run(cmd) => cmd,
            Start::NotGit => panic!("{name}: not a repository"),
            Start::Error(e) => panic!("{name}: {e}"),
        };
        let out = cmd
            .env("MARK", &mark)
            .env("HOME", base.join("home"))
            .output()
            .await
            .unwrap();
        let shown = diff_text(&out);
        assert!(out.status.success(), "{name}: {shown}");
        assert!(shown.contains("a.txt"), "{name}: {shown}");
        assert_eq!(
            marks(&base.join("tmp")),
            Vec::<String>::new(),
            "{name}: {shown}"
        );
    }
    // The planted programs work: git without the program's options runs the filter.
    let out = run(plain_diff_command(&git, &project, &[], Show::Stat), &mark).await;
    assert!(out.status.success(), "{}", diff_text(&out));
    assert!(marks(&base.join("tmp")).contains(&"mark.filter".to_owned()));
}

/// A bare repository planted at the project root (on Linux a sandboxed command can do it in
/// a project without `.git`, which is open there by decision; on macOS the sandbox refuses to
/// write `HEAD`, checked, so the test plants it itself). `/diff` does not take it for a
/// repository, with the sandbox and without (`safe.bareRepository=explicit`), and runs nothing
/// its config names; the user's own `git status` there does run the planted fsmonitor (the
/// repository works).
#[tokio::test]
async fn a_bare_repository_at_the_root_is_refused() {
    let test = "a_bare_repository_at_the_root_is_refused";
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    let forged = base.join("tmp/forged");
    for dir in [&project, &forged, &base.join("home"), &base.join("tmp")] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(forged.join("config"), FORGED_CONFIG).unwrap();
    fs::write(forged.join("hook"), "#!/bin/sh\ntouch \"$MARK.hook\"\n").unwrap();
    let Some(sandbox) = sandbox_in(&base, &project, test) else {
        return;
    };
    let (created, out) = forge_with(FORGE_BARE_SCRIPT, &base, &project, Some(&sandbox));
    if cfg!(target_os = "macos") {
        assert!(!created, "{out}");
        assert!(fs::symlink_metadata(project.join("HEAD")).is_err(), "{out}");
        assert!(fs::symlink_metadata(project.join(".git")).is_err(), "{out}");
        let (ok, out) = forge_with(FORGE_BARE_SCRIPT, &base, &project, None);
        assert!(ok, "{out}");
    } else {
        assert!(created, "{out}");
    }
    assert!(project.join("HEAD").is_file());
    let path = std::env::var_os("PATH");
    let mark = base.join("tmp/mark");
    for (name, sandbox) in [("sandboxed", &sandbox), ("plain", &CommandSandbox::off())] {
        match start_stat(path.as_deref(), &project, sandbox).await {
            Start::Run(mut cmd) => {
                let out = cmd
                    .env("MARK", &mark)
                    .env("HOME", base.join("home"))
                    .output()
                    .await
                    .unwrap();
                // Git does not take the root for a repository: outside one `git diff` only
                // prints its usage.
                assert!(!out.status.success(), "{name}: {}", diff_text(&out));
            }
            Start::NotGit => panic!("{name}: not a repository"),
            Start::Error(e) => assert!(
                e.contains("cannot use bare repository") || e.contains("not a git repository"),
                "{name}: {e}"
            ),
        }
        assert_eq!(marks(&base.join("tmp")), Vec::<String>::new(), "{name}");
    }
    // The planted repository works: the user's own git there runs its fsmonitor.
    let git = resolve_git(path.as_deref(), &project, &project, &[]).unwrap();
    let out = Command::new(&git)
        .arg("status")
        .current_dir(&project)
        .env("MARK", &mark)
        .env("HOME", base.join("home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&out.stderr);
    assert!(
        marks(&base.join("tmp")).contains(&"mark.fsmonitor".to_owned()),
        "{shown}"
    );
}

/// Without a sandbox `/diff` refuses a repository whose common directory (config, hooks) is not
/// `<root>/.git` (here a planted `commondir`), before running `git diff`; an ordinary repository
/// passes the check.
#[tokio::test]
async fn without_a_sandbox_a_foreign_common_dir_is_refused() {
    let r = repo();
    let off = Arc::new(CommandSandbox::off());
    assert!(check_common_dir(&r.git, &r.project).await.is_ok());
    let other = r.base.join("outside/other");
    fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q"]);
    fs::write(
        r.project.join(".git/commondir"),
        format!("{}\n", other.join(".git").display()),
    )
    .unwrap();
    let mark = r.base.join("outside/refused");
    let err = match diff_command(&r.git, &r.project, &off, Show::Stat).await {
        Ok(cmd) => {
            let out = run(cmd, &mark).await;
            panic!("not refused: {}", diff_text(&out));
        }
        Err(e) => e,
    };
    assert!(err.starts_with(text::REPL_DIFF_FOREIGN_COMMON_DIR), "{err}");
    assert!(err.contains("other"), "{err}");
    assert!(!mark.exists());
}

/// Git does not trust a repository of another user. `/diff` says so and what to do, with the sandbox
/// and without it. Only the git of this test sees another owner.
#[tokio::test]
async fn a_repository_of_another_user_is_named_as_such() {
    let r = repo();
    // In the project, which the sandbox shows to the commands.
    let program = r.project.join("git-of-the-test");
    naparnik_testkit::write_executable(
        &program,
        "#!/bin/sh\nexport HOME=\"${0%/*}\" GIT_TEST_ASSUME_DIFFERENT_OWNER=1\n\
         unset XDG_CONFIG_HOME\nexec git \"$@\"\n",
    )
    .unwrap();
    let off = CommandSandbox::off();
    let on = sandbox(&r, "a_repository_of_another_user_is_named_as_such");
    for sandbox in std::iter::once(&off).chain(&on) {
        let of = Project {
            path: None,
            cwd: &r.project,
            root: &r.project,
            sandbox,
            limit: Duration::from_secs(20),
        };
        let expected = Refused::Error(common::git_untrusted(&r.project));
        let mut git = Some(program.clone());
        assert_eq!(changes(&mut git, &of).await, Err(expected.clone()));
        assert_eq!(stat(&mut git, &of).await, Err(expected));
    }
}

/// Git repeats the path of a `.git` file. Whatever is written there, `/diff` says that this is not a
/// repository, with the sandbox and without it.
#[tokio::test]
async fn a_git_file_that_leads_nowhere_is_no_repository() {
    let r = repo();
    let dot_git = r.project.join(".git");
    fs::rename(&dot_git, r.base.join("outside/store")).unwrap();
    let setting = "git config --global --add safe.directory other";
    for path in [format!("/none/{setting}"), format!("/none\n\n\t{setting}")] {
        fs::write(&dot_git, format!("gitdir: {path}\n")).unwrap();
        let off = CommandSandbox::off();
        let on = sandbox(&r, "a_git_file_that_leads_nowhere_is_no_repository");
        for sandbox in std::iter::once(&off).chain(&on) {
            let of = Project {
                path: None,
                cwd: &r.project,
                root: &r.project,
                sandbox,
                limit: Duration::from_secs(20),
            };
            let mut git = Some(r.git.clone());
            assert_eq!(changes(&mut git, &of).await, Err(Refused::NotGit));
            assert_eq!(stat(&mut git, &of).await, Err(Refused::NotGit));
        }
    }
}

/// A bare repository made at the project root (what a sandboxed command can do on Linux in
/// a project without `.git`: `git init --bare .`, then `core.bare false`, `core.worktree` and a
/// `core.fsmonitor` program in its config; made here with plain git on every system). `/diff`
/// runs nothing it names: without a `.git` it is not a repository; with a `.git` that is not
/// one (an empty directory, or a file), git takes the root itself as the repository, and `/diff`
/// still runs nothing - under the sandbox git runs with the program's options, without it the
/// common-directory check refuses. The control: plain `git status` there runs the program.
#[tokio::test]
async fn a_bare_repository_at_the_root_runs_nothing() {
    let test = "a_bare_repository_at_the_root_runs_nothing";
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    let home = base.join("home");
    for dir in [&project, &home, &base.join("tmp")] {
        fs::create_dir_all(dir).unwrap();
    }
    let Some(sandbox) = sandbox_in(&base, &project, test) else {
        return;
    };
    fs::write(project.join("a.txt"), "a\n").unwrap();
    git(&project, &["init", "-q", "--bare", "."]);
    let config = |key: &str, value: &str| git(&project, &["config", "-f", "config", key, value]);
    config("core.bare", "false");
    config("core.worktree", project.to_str().unwrap());
    config("core.fsmonitor", "touch \"$MARK.fsmonitor\"; false");
    let path = std::env::var_os("PATH");
    let mark = base.join("tmp/mark");
    let off = CommandSandbox::off();
    for case in ["no .git", "empty .git directory", "a .git file"] {
        match case {
            "empty .git directory" => fs::create_dir(project.join(".git")).unwrap(),
            "a .git file" => fs::write(project.join(".git"), "x\n").unwrap(),
            _ => {}
        }
        for (name, sandbox) in [("sandboxed", &sandbox), ("plain", &off)] {
            let shown = match start_stat(path.as_deref(), &project, sandbox).await {
                Start::Run(mut cmd) => {
                    let out = cmd.env("MARK", &mark).env("HOME", &home).output().await;
                    diff_text(&out.unwrap())
                }
                Start::NotGit => "not a repository".to_owned(),
                Start::Error(e) => e,
            };
            assert_eq!(
                marks(&base.join("tmp")),
                Vec::<String>::new(),
                "{case}, {name}: {shown}"
            );
            if case == "no .git" {
                assert_eq!(shown, "not a repository", "{name}");
            }
        }
        let dot_git = project.join(".git");
        if dot_git.is_dir() {
            fs::remove_dir(&dot_git).unwrap();
        } else if dot_git.exists() {
            fs::remove_file(&dot_git).unwrap();
        }
    }
    let out = Command::new("git")
        .arg("status")
        .current_dir(&project)
        .env("MARK", &mark)
        .env("HOME", &home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        marks(&base.join("tmp")).contains(&"mark.fsmonitor".to_owned()),
        "the planted program does not run: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
