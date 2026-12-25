//! `/diff` with a real git: a partial clone is not completed from its remote, and the hooks of the
//! repository's settings do not run. The programs the settings name only create a marker file in
//! the test's own temp directory (`MARK`).
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, SystemTime};

use naparnik_core::sandbox::CommandSandbox;

use super::tests::git;
use super::{Show, diff_command, diff_text, output_within, resolve_git, text};

struct Repo {
    tmp: tempfile::TempDir,
    project: PathBuf,
    git: PathBuf,
}

impl Repo {
    /// `project` in `tmp`, which must exist by now.
    fn new(tmp: tempfile::TempDir) -> Self {
        let project = tmp.path().join("project").canonicalize().unwrap();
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
    // The program does start when git is not told otherwise.
    let mark = r.mark("control");
    let out = r.bare_diff(&[], &[], &mark).await;
    assert!(mark.exists(), "{}", diff_text(&out));
}

/// What `git config` listed becomes options, or a message: a name `-c` cannot carry, a list of
/// another form, a git that failed.
#[test]
fn the_list_of_settings_becomes_options_or_a_message() {
    use std::os::unix::process::ExitStatusExt;
    let parsed = |code: i32, stdout: &[u8]| {
        super::parse_overrides(&Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: stdout.to_vec(),
            stderr: b"fatal: x\n".to_vec(),
        })
    };
    let options = parsed(0, b"global\0hook.b.command\0local\0hook.a.command\0");
    assert_eq!(options.unwrap(), ["-c", "hook.a.enabled=false"]);
    assert_eq!(parsed(0, b"").unwrap(), Vec::<String>::new());
    let err = parsed(0, b"local\0hook.a=b.command\nx\0").unwrap_err();
    assert_eq!(err, format!("{} hook.a=b", text::REPL_DIFF_BAD_NAME));
    let err = parsed(0, b"local\0").unwrap_err();
    assert_eq!(err, text::REPL_DIFF_BAD_LISTING);
    let err = parsed(1, b"").unwrap_err();
    assert_eq!(err, format!("{} fatal: x", text::REPL_DIFF_CHECK_FAILED));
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
    let mut list = super::overrides_command(&r.git, &r.project, &off).unwrap();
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
    let filter = format!("[filter \"lfs\"]\n\tclean = sh '{}'\n", script.display());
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
    let options = ["-c", "core.hooksPath=/dev/null"];
    let out = r.bare_diff(&options, &[], &mark).await;
    assert!(out.status.success(), "{}", diff_text(&out));
    if !mark.exists() {
        let _ = writeln!(
            std::io::stderr(),
            "not proven: this git runs no hooks of the settings"
        );
    }
}
