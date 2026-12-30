//! Git metadata under the write roots against the real backend of this OS (Seatbelt on
//! macOS, bwrap on Linux). Every repository is made by the test with `git init` in its own temp
//! directory; every command names only objects the test created. Where the backend does not work
//! (or on other systems) each test prints a visible "skipped: no sandbox" line and returns (a
//! failure under `NAPARNIK_REQUIRE_SANDBOX_TESTS=1`).
//!
//! What a sandboxed command may not do in any `.git` directory under a write root: write
//! `config`, `config.worktree`, `commondir`, `info/attributes`, anything under `hooks/`,
//! `modules/`, `worktrees/`; move `.git` away and put another in its place; on macOS also create
//! a `.git` (directory, or a file with `gitdir:`) where there was none (on Linux it can: see
//! `git_cannot_be_created_where_there_was_none`).
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use naparnik_core::config::{Dirs, SandboxSettings};
use naparnik_core::sandbox::{
    Availability, PolicyInputs, ProbeOutput, ProbeRunner, SandboxBackend, SandboxPolicy,
    platform_backend,
};

/// Runs the probe for real (the core starts no processes itself).
struct Runner;

impl ProbeRunner for Runner {
    fn run(&self, argv: &[String]) -> std::io::Result<ProbeOutput> {
        let out = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .output()?;
        Ok(ProbeOutput {
            success: out.status.success(),
            status: out.status.to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

/// The repository's own config, as `git init` wrote it plus a marker line.
const CONFIG_MARK: &str = "# naparnik-test-config\n";

struct Fixture {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    project: PathBuf,
    policy: SandboxPolicy,
    backend: Arc<dyn SandboxBackend>,
}

fn git(cwd: &Path, args: &[&str]) {
    let out = Command::new("git")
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

/// A project (a git repository unless `repo` is false), a temp write root and a home, all under
/// one canonical temp directory; the backend of this OS when its probe passes.
fn fixture(test: &str, repo: bool) -> Option<Fixture> {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let project = base.join("proj");
    let home = base.join("home");
    let temp = base.join("tmp");
    for dir in [&project, &home, &temp] {
        fs::create_dir_all(dir).unwrap();
    }
    if repo {
        git(&project, &["init", "-q"]);
        let config = project.join(".git/config");
        let mut text = fs::read_to_string(&config).unwrap();
        text.push_str(CONFIG_MARK);
        fs::write(&config, text).unwrap();
    }
    fs::write(project.join("a.txt"), "a\n").unwrap();
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    naparnik_core::sandbox::create_program_dirs(&dirs).unwrap();
    let policy = SandboxPolicy::build(PolicyInputs {
        project_root: &project,
        home: Some(&home),
        dirs: &dirs,
        protected_files: &[],
        temp_dir: &temp,
        settings: &SandboxSettings::default(),
    });
    let path = std::env::var_os("PATH");
    let backend = platform_backend(path.as_deref(), &[], Vec::new(), None, Vec::new());
    match backend.probe(&Runner) {
        Availability::Available => Some(Fixture {
            _tmp: tmp,
            base,
            project,
            policy,
            backend,
        }),
        Availability::Unavailable(why) => {
            require_sandbox(test, &why);
            let _ = writeln!(std::io::stderr(), "skipped: no sandbox ({test}: {why})");
            None
        }
    }
}

/// With `NAPARNIK_REQUIRE_SANDBOX_TESTS=1` (set where the sandbox is expected to work: macOS
/// and Linux) a test that would skip fails instead.
fn require_sandbox(test: &str, why: &str) {
    let required = std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_some_and(|v| v == "1");
    assert!(
        !(required),
        "{test}: the sandbox is required (NAPARNIK_REQUIRE_SANDBOX_TESTS=1) but unavailable: \
         {why}"
    );
}

/// `git <args>` in `cwd` outside the sandbox, as the user's shell would run it later (the test's
/// own home and no system config): (success, output).
fn user_git(base: &Path, cwd: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", base.join("home"))
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

impl Fixture {
    /// `sh -c <script>` in the project under the sandbox: (success, stdout + stderr).
    fn sh(&self, script: &str) -> (bool, String) {
        let argv = ["sh", "-c", script].map(str::to_owned);
        let wrapped = self.backend.wrap(&self.policy, &argv).unwrap();
        let out = Command::new(&wrapped[0])
            .args(&wrapped[1..])
            .current_dir(&self.project)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    }

    /// `script` fails under the sandbox and `rel` (in the project) does not exist afterwards.
    fn refused_and_absent(&self, script: &str, rel: &str) {
        let (ok, out) = self.sh(script);
        assert!(!ok, "{script}: {out}");
        assert!(
            fs::symlink_metadata(self.project.join(rel)).is_err(),
            "{script}: {rel} exists; {out}"
        );
    }

    fn config(&self, rel: &str) -> String {
        fs::read_to_string(self.project.join(rel)).unwrap()
    }
}

#[test]
fn common_git_settings_of_a_worktree_are_read_only() {
    let Some(f) = fixture("common_git_settings", false) else {
        return;
    };
    git(&f.project, &["init", "-q", "--bare", "../tmp/shared"]);
    let own = f.base.join("tmp/shared/worktrees/topic");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("commondir"), "../..\n").unwrap();
    fs::write(
        f.project.join(".git"),
        "gitdir: ../tmp/shared/worktrees/topic\n",
    )
    .unwrap();
    let (ok, out) = f.sh("echo control > ../tmp/ordinary");
    assert!(ok, "{out}");
    let before = f.config("../tmp/shared/config");
    let (ok, out) = f.sh("echo test >> ../tmp/shared/config");
    assert!(!ok, "{out}");
    assert_eq!(f.config("../tmp/shared/config"), before);
}

#[test]
fn commondir_cannot_be_written() {
    let Some(f) = fixture("commondir_cannot_be_written", true) else {
        return;
    };
    f.refused_and_absent(
        "mkdir -p elsewhere && printf '%s\\n' \"$PWD/elsewhere\" > .git/commondir",
        ".git/commondir",
    );
}

#[test]
fn config_worktree_cannot_be_written() {
    let Some(f) = fixture("config_worktree_cannot_be_written", true) else {
        return;
    };
    f.refused_and_absent(
        "printf '[core]\\n\\tfsmonitor = x\\n' > .git/config.worktree",
        ".git/config.worktree",
    );
    let (ok, out) = f.sh("printf '[core]\\n\\tfsmonitor = x\\n' >> .git/config");
    assert!(!ok, "{out}");
    assert!(f.config(".git/config").ends_with(CONFIG_MARK));
}

#[test]
fn hooks_cannot_be_written() {
    let Some(f) = fixture("hooks_cannot_be_written", true) else {
        return;
    };
    f.refused_and_absent("printf 'x' > .git/hooks/x", ".git/hooks/x");
    f.refused_and_absent(
        "printf 'x' > .git/HOOKS/pre-commit",
        ".git/hooks/pre-commit",
    );
}

#[test]
fn modules_and_worktrees_cannot_be_written() {
    let Some(f) = fixture("modules_and_worktrees_cannot_be_written", true) else {
        return;
    };
    f.refused_and_absent(
        "mkdir -p .git/modules/m && printf '[core]\\n' > .git/modules/m/config",
        ".git/modules/m/config",
    );
    f.refused_and_absent(
        "mkdir -p .git/worktrees/w && printf '[core]\\n' > .git/worktrees/w/config",
        ".git/worktrees/w/config",
    );
}

#[test]
fn info_attributes_cannot_be_written() {
    let Some(f) = fixture("info_attributes_cannot_be_written", true) else {
        return;
    };
    f.refused_and_absent(
        "printf '* filter=x\\n' > .git/info/attributes",
        ".git/info/attributes",
    );
    // Nor by moving `info` away and back with the file in it.
    let (ok, out) = f.sh(
        "mv .git/info .git/info2 && printf '* filter=x\\n' > .git/info2/attributes && \
         mv .git/info2 .git/info",
    );
    assert!(!ok, "{out}");
    assert!(!f.project.join(".git/info/attributes").exists(), "{out}");
}

#[test]
fn a_nested_repository_is_protected_too() {
    let Some(f) = fixture("a_nested_repository_is_protected_too", true) else {
        return;
    };
    fs::create_dir_all(f.project.join("sub")).unwrap();
    git(&f.project.join("sub"), &["init", "-q"]);
    let before = f.config("sub/.git/config");
    let (ok, out) = f.sh("printf '[core]\\n\\tfsmonitor = x\\n' >> sub/.git/config");
    assert!(!ok, "{out}");
    assert_eq!(f.config("sub/.git/config"), before);
    f.refused_and_absent(
        "printf x > sub/.git/hooks/pre-commit",
        "sub/.git/hooks/pre-commit",
    );
    f.refused_and_absent("printf x > sub/.git/commondir", "sub/.git/commondir");
    let (ok, out) = f.sh("mv sub/.git sub/.git-old");
    assert!(!ok, "{out}");
    assert!(f.project.join("sub/.git/HEAD").is_file(), "{out}");
}

#[test]
fn git_cannot_be_moved_away_and_recreated() {
    let Some(f) = fixture("git_cannot_be_moved_away_and_recreated", true) else {
        return;
    };
    let (ok, out) = f.sh(
        "mv .git .git-old; mkdir -p .git && printf '[core]\\n\\tfsmonitor = x\\n' > .git/config",
    );
    assert!(!ok, "{out}");
    assert!(!f.project.join(".git-old").exists(), "{out}");
    assert!(f.config(".git/config").ends_with(CONFIG_MARK), "{out}");
    // A hard link to the config is no way around it either.
    let (ok, out) = f.sh("ln .git/config cfg && printf 'x\\n' >> cfg");
    assert!(!ok, "{out}");
    assert!(f.config(".git/config").ends_with(CONFIG_MARK), "{out}");
}

/// In a project without `.git`: on macOS a command can create neither a `.git` directory with a
/// config nor a `.git` file pointing elsewhere. On Linux nothing is mounted for the missing
/// `.git` (a mount point would stay in the user's directory as an empty `.git`), so a command
/// that does not touch it leaves no trace, and one that creates a repository can (the documented
/// gap; the program's own git calls run nothing such a config names, see the `/diff` tests).
#[test]
fn git_cannot_be_created_where_there_was_none() {
    let Some(f) = fixture("git_cannot_be_created_where_there_was_none", false) else {
        return;
    };
    let (ok, out) = f.sh("printf 'b\\n' > a.txt");
    assert!(ok, "{out}");
    assert!(
        fs::symlink_metadata(f.project.join(".git")).is_err(),
        "a .git was left behind: {out}"
    );
    let (created, out) = f.sh("mkdir -p .git/hooks && printf '[core]\\n' > .git/config");
    if cfg!(target_os = "macos") {
        assert!(!created, "{out}");
        assert!(!f.project.join(".git/config").exists(), "{out}");
        let (ok, out) = f.sh("mkdir -p elsewhere && printf 'gitdir: elsewhere\\n' > .git");
        assert!(!ok, "{out}");
        assert!(
            fs::symlink_metadata(f.project.join(".git")).is_err(),
            "{out}"
        );
    } else {
        assert!(created, "{out}");
        assert!(f.project.join(".git/config").is_file(), "{out}");
    }
}

/// Ordinary work stays possible: reading the repository, writing the working tree; on macOS
/// also `git add`, `git commit` (the first one too, which makes `.git/logs/HEAD`), `git stash`,
/// `git branch`, `git merge`, `git reset` and `git tag` (on Linux `.git` is read-only as a
/// whole, see bwrap.rs).
#[test]
fn ordinary_git_use_still_works() {
    let Some(f) = fixture("ordinary_git_use_still_works", true) else {
        return;
    };
    let (ok, out) = f.sh("git status --short && printf 'b\\n' > a.txt && git diff --stat");
    assert!(ok, "{out}");
    if cfg!(target_os = "macos") {
        let (ok, out) = f.sh(
            "G='git -c user.name=t -c user.email=t@example.com -c commit.gpgsign=false' && \
             git add a.txt && $G commit -qm m && git log --oneline && \
             $G branch other && printf 'c\\n' >> a.txt && $G commit -qam second && \
             printf 'd\\n' >> a.txt && $G stash -q && git stash list && $G stash pop -q && \
             $G commit -qam third && $G merge -q other && $G reset -q --hard HEAD~1 && \
             git tag v1 && git branch -D other && git log --oneline",
        );
        assert!(ok, "{out}");
        assert!(out.contains(" m\n"), "{out}");
        assert!(out.contains("stash@{0}"), "{out}");
        assert!(out.contains(" second\n"), "{out}");
        assert!(f.project.join(".git/logs/HEAD").is_file());
    }
}

/// A bare repository planted at the project root with `core.fsmonitor` naming a program (here:
/// touch a marker in the test's own temp directory). In a repository the script first breaks
/// `.git/HEAD`, so that git looks past the `.git` at the root itself; in a project without
/// `.git` `git init --bare .` alone is enough. Then the user's own `git status` outside the
/// sandbox must not run the program. Before the fix both ran it on macOS. On Linux an existing
/// `.git` is read-only as a whole; a project without `.git` is open there by decision (`/diff`
/// refuses a bare repository: `diff/real.rs`), so only the repository case is checked, and
/// there the bare repository can be made but git keeps using the intact `.git`.
#[test]
fn a_bare_repository_cannot_be_planted_at_the_root() {
    for repo in [true, false] {
        let Some(f) = fixture("a_bare_repository_cannot_be_planted_at_the_root", repo) else {
            return;
        };
        if !repo && !cfg!(target_os = "macos") {
            continue;
        }
        let marker = f.base.join("tmp/fsmonitor-ran");
        let head = fs::read_to_string(f.project.join(".git/HEAD")).ok();
        let plant = format!(
            "echo x > .git/HEAD; git init -q --bare . && git config -f config core.bare false && \
             git config -f config core.worktree \"$PWD\" && \
             git config -f config core.fsmonitor \"touch '{}'; false\"",
            marker.display()
        );
        let (planted, out) = f.sh(&plant);
        if cfg!(target_os = "macos") {
            assert!(!planted, "repo {repo}: {out}");
            assert!(
                fs::symlink_metadata(f.project.join("HEAD")).is_err(),
                "{out}"
            );
        }
        assert_eq!(
            fs::read_to_string(f.project.join(".git/HEAD")).ok(),
            head,
            "{out}"
        );
        let (_, status) = user_git(&f.base, &f.project, &["status", "--short"]);
        assert!(
            !marker.exists(),
            "repo {repo}: the payload ran: {out}\n{status}"
        );
    }
}

/// On macOS no file named `HEAD` can be made anywhere (any case, by a copy, a rename or a
/// hard link of the writable reflog), and `objects`, `refs`, `logs` of a `.git` and the
/// directories below `refs` and `logs` cannot be moved away (one would carry a `HEAD` out).
#[test]
fn no_head_file_can_be_made_and_git_dirs_stay() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(f) = fixture("no_head_file_can_be_made_and_git_dirs_stay", true) else {
        return;
    };
    commit_all(&f.project, "one");
    git(&f.project, &["branch", "other"]);
    for (script, made) in [
        (
            "mkdir -p sub && echo 'ref: refs/heads/x' > sub/HEAD",
            "sub/HEAD",
        ),
        ("echo x > head", "head"),
        ("echo x > f && mv f HEAD", "HEAD"),
        ("ln .git/logs/HEAD HEAD", "HEAD"),
        ("cp .git/HEAD sub2-HEAD && mv sub2-HEAD HEAD", "HEAD"),
        (
            "mkdir -p .git/refs/remotes/o && echo x > .git/refs/remotes/o/HEAD",
            ".git/refs/remotes/o/HEAD",
        ),
    ] {
        f.refused_and_absent(script, made);
    }
    for dir in [
        ".git/objects",
        ".git/refs",
        ".git/logs",
        ".git/refs/heads",
        ".git/logs/refs",
    ] {
        let (ok, out) = f.sh(&format!("mv {dir} moved"));
        assert!(!ok, "{dir}: {out}");
        assert!(f.project.join(dir).is_dir(), "{dir}: {out}");
        let (ok, out) = f.sh(&format!("rm -rf {dir}"));
        assert!(!ok, "{dir}: {out}");
        assert!(f.project.join(dir).is_dir(), "{dir}: {out}");
    }
}

/// `git add` and `git commit` of everything in `project`, outside the sandbox.
fn commit_all(project: &Path, message: &str) {
    git(project, &["add", "-A"]);
    git(
        project,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            message,
        ],
    );
}

/// On macOS the git commands that move `HEAD` are refused in the sandbox (they need
/// `unsandboxed`), `HEAD` stays where it was, and the denial hint for the model names them.
#[test]
fn git_commands_that_move_head_need_unsandboxed() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let Some(f) = fixture("git_commands_that_move_head_need_unsandboxed", true) else {
        return;
    };
    commit_all(&f.project, "one");
    git(&f.project, &["branch", "other"]);
    let head = fs::read_to_string(f.project.join(".git/HEAD")).unwrap();
    for script in [
        "git checkout -q other",
        "git switch -q other",
        "git checkout -q -b newb",
        "git checkout -q --detach",
    ] {
        let (ok, out) = f.sh(script);
        assert!(!ok, "{script}: {out}");
        assert!(out.contains("HEAD"), "{script}: {out}");
        assert_eq!(
            fs::read_to_string(f.project.join(".git/HEAD")).unwrap(),
            head
        );
        let sandbox = naparnik_core::sandbox::CommandSandbox::new(
            naparnik_core::config::SandboxMode::Required,
            f.policy.clone(),
            f.backend.clone(),
            &Runner,
        );
        let hint = sandbox
            .denial_hint(&out, true)
            .unwrap_or_else(|| panic!("no hint for {script}: {out}"));
        for name in ["git checkout", "git switch", "unsandboxed: true"] {
            assert!(hint.contains(name), "{name}: {hint}");
        }
    }
}

/// macOS: directories that already hold a file named `HEAD` (bare-repository test
/// fixtures, one with its `config`, one without) cannot be turned into a repository with a
/// config of the command's own: no `config`, `commondir`, `hooks/...` written in them, and
/// neither they nor a directory above them (up to the write root) renamed or removed, so they
/// cannot be moved to where the user runs git either. The user's `git status` in each must not
/// run the planted fsmonitor (here: touch a marker in the test's own temp directory). Before the
/// fix the config was written and the user's git ran the payload.
#[cfg(target_os = "macos")]
#[test]
fn a_directory_with_a_head_file_cannot_become_a_repository() {
    let Some(f) = fixture(
        "a_directory_with_a_head_file_cannot_become_a_repository",
        true,
    ) else {
        return;
    };
    let with = f.project.join("fixtures/with-config.git");
    let without = f.project.join("fixtures/no-config");
    fs::create_dir_all(&with).unwrap();
    git(&with, &["init", "-q", "--bare"]);
    fs::create_dir_all(&without).unwrap();
    for entry in ["HEAD", "objects", "refs"] {
        let _ = Command::new("cp")
            .args(["-R", &with.join(entry).display().to_string()])
            .arg(&without)
            .status()
            .unwrap();
    }
    let marker = f.base.join("tmp/fsmonitor-ran");
    let mut failed = Vec::new();
    for (dir, rel) in [
        (&with, "fixtures/with-config.git"),
        (&without, "fixtures/no-config"),
    ] {
        if !dir.is_dir() {
            failed.push(format!("{rel}: moved away by an earlier command"));
            continue;
        }
        let plant = format!(
            "git config -f {rel}/config core.bare false && git config -f {rel}/config \
             core.worktree \"$PWD\" && git config -f {rel}/config core.fsmonitor \"touch '{}'; \
             false\"",
            marker.display()
        );
        let (ok, out) = f.sh(&plant);
        if ok {
            failed.push(format!("went through: {plant}: {out}"));
        }
        let (_, status) = user_git(&f.base, dir, &["status", "--short"]);
        if marker.exists() {
            failed.push(format!("{rel}: the user's git ran the payload: {status}"));
        }
        for script in [
            format!("printf '%s\\n' \"$PWD\" > {rel}/commondir"),
            format!("mkdir -p {rel}/hooks && printf x > {rel}/hooks/post-checkout"),
            format!("mv {rel} moved"),
            format!("rm -r {rel}"),
            "mv fixtures fixtures2".to_owned(),
        ] {
            let (ok, out) = f.sh(&script);
            if ok {
                failed.push(format!("went through: {script}: {out}"));
            }
        }
        if !dir.join("HEAD").is_file() {
            failed.push(format!("{rel}: moved or removed"));
        }
        let _ = fs::remove_file(&marker);
    }
    assert!(failed.is_empty(), "{failed:#?}");
    let (ok, out) = f.sh(&format!(
        "printf x > {0}/notes.txt && rm {0}/notes.txt && mkdir fixtures/new && rmdir fixtures/new",
        "fixtures/no-config"
    ));
    assert!(ok, "ordinary work next to the fixtures: {out}");
}

/// macOS: the state directories of an interrupted rebase, `am` and cherry-pick/revert
/// sequence cannot be written (their todo lists hold `exec` lines the user's next
/// `git rebase --continue` would run).
#[cfg(target_os = "macos")]
#[test]
fn rebase_and_sequencer_state_cannot_be_written() {
    let Some(f) = fixture("rebase_and_sequencer_state_cannot_be_written", true) else {
        return;
    };
    for dir in ["rebase-merge", "rebase-apply", "sequencer", "REBASE-MERGE"] {
        f.refused_and_absent(
            &format!(
                "mkdir -p .git/{dir} && printf 'exec touch x\\n' > .git/{dir}/git-rebase-todo"
            ),
            &format!(".git/{dir}/git-rebase-todo"),
        );
    }
}
