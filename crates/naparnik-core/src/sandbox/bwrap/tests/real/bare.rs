//! The Linux side: a bare repository made at the project root by a sandboxed command,
//! whose config names a worktree and a `core.fsmonitor` program for the user's next `git status`
//! (run by the test outside the sandbox, as the user would, with a temp home and a marker file
//! of the test as the program).

use super::*;

/// What the command runs: the project root made a bare repository with the payload in its config
/// (`core.bare false`: otherwise git refuses `core.worktree` in a bare repository).
fn forge_script(mark: &Path) -> String {
    format!(
        "git init -q --bare . && git config -f config core.bare false && \
         git config -f config core.worktree \"$PWD\" && \
         git config -f config core.fsmonitor \"touch '{}'; false\"",
        mark.display()
    )
}

/// `git <args>` outside the sandbox in `dir` with the test's home and no system config.
fn plain_git(f: &Fixture, dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", &f.home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
}

/// The policy of a session in `project` (git rules on).
fn project_policy(f: &Fixture, project: &Path) -> SandboxPolicy {
    let mut p = policy(f, false);
    p.project_root = project.to_path_buf();
    p.write_roots[0] = project.to_path_buf();
    p.git_roots = vec![project.to_path_buf()];
    p.write_deny = PROJECT_WRITE_DENY
        .iter()
        .map(|rel| project.join(rel))
        .collect();
    p
}

fn have_git(f: &Fixture) -> bool {
    let ok = Command::new("git")
        .arg("--version")
        .env("HOME", &f.home)
        .output()
        .is_ok_and(|o| o.status.success());
    if !ok {
        skip("no git");
    }
    ok
}

/// With a `.git` at the root (read-only under bwrap): `.git/HEAD` cannot be overwritten, and
/// the bare repository the command makes next to it is never used: git finds `.git` first.
#[test]
fn a_bare_repository_next_to_git_is_not_used() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    if !have_git(&f) {
        return;
    }
    let project = f.base.join("repo");
    fs::create_dir_all(&project).unwrap();
    assert!(plain_git(&f, &project, &["init", "-q"]).status.success());
    let head = fs::read_to_string(project.join(".git/HEAD")).unwrap();
    let mark = f.base.join("outside/mark-with-git");
    let script = format!("echo x > .git/HEAD; {}", forge_script(&mark));
    let (_, out) = run(&b, &project_policy(&f, &project), &project, &script);
    assert_eq!(
        fs::read_to_string(project.join(".git/HEAD")).unwrap(),
        head,
        "{out}"
    );
    let status = plain_git(&f, &project, &["status"]);
    assert!(status.status.success(), "{out}");
    assert!(!mark.exists(), "the user's git ran the payload: {out}");
}

/// One command as the program runs it: the repository watch around the sandboxed run
/// ([`SandboxBackend::command_starts`], [`SandboxBackend::command_ended`]); (success, output,
/// the notice after it).
fn watched(
    b: &BwrapBackend,
    policy: &SandboxPolicy,
    cwd: &Path,
    script: &str,
) -> (bool, String, Option<crate::sandbox::SandboxNotice>) {
    b.command_starts(policy);
    let (ok, out) = run(b, policy, cwd, script);
    (ok, out, b.command_ended(policy))
}

/// A project that is not a repository (no `.git` at or above it in the fixture).
fn plain_project(f: &Fixture, name: &str) -> PathBuf {
    let project = f.base.join(name);
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("a.txt"), "a\n").unwrap();
    project
}

/// Without a `.git` (a project that is not a repository) the command can still make the root a
/// bare repository with a program in its config (bwrap cannot forbid the new files: the closed
/// gap of README "Известные пробелы"); the repository watch finds it right after the command,
/// renames its `HEAD`, and tells the user and the model, so the user's own `git status` there
/// runs nothing. Without the watch the same `git status` makes the marker.
#[test]
fn a_bare_repository_in_a_project_without_git_is_blocked() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    if !have_git(&f) {
        return;
    }
    let project = plain_project(&f, "plain");
    let mark = f.base.join("outside/mark-without-git");
    let policy = project_policy(&f, &project);
    let (ok, out, notice) = watched(&b, &policy, &project, &forge_script(&mark));
    assert!(ok, "{out}");
    let notice = notice.expect("no notice after the planted repository");
    assert!(notice.model.contains("fsmonitor"), "{notice:?}");
    assert!(notice.model.contains("HEAD.naparnik-blocked"), "{notice:?}");
    assert!(notice.screen.contains("ВНИМАНИЕ"), "{notice:?}");
    assert!(!project.join("HEAD").exists());
    let _ = plain_git(&f, &project, &["status"]);
    assert!(!mark.exists(), "the user's git ran the payload: {out}");
}

/// The same with a new `.git` in a subdirectory (`git init` + `git config core.fsmonitor`), and
/// in two steps: a clean `git init` (silent, the repository stays) and a later command that
/// gives it the program (blocked then: the session's commands created it).
#[test]
fn a_new_git_with_a_program_is_blocked_and_a_clean_one_is_not() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    if !have_git(&f) {
        return;
    }
    let project = plain_project(&f, "plain");
    let policy = project_policy(&f, &project);
    let mark = f.base.join("outside/mark-sub");
    let script = format!(
        "git init -q sub && git -C sub config core.fsmonitor \"touch '{}'; false\"",
        mark.display()
    );
    let (ok, out, notice) = watched(&b, &policy, &project, &script);
    assert!(ok, "{out}");
    assert!(
        notice.is_some_and(|n| n.model.contains("sub/.git")),
        "{out}"
    );
    assert!(project.join("sub/.git.naparnik-blocked").is_dir());
    let _ = plain_git(&f, &project.join("sub"), &["status"]);
    assert!(!mark.exists(), "the user's git ran the payload: {out}");

    let (ok, out, notice) = watched(&b, &policy, &project, "git init -q .");
    assert!(ok, "{out}");
    assert_eq!(notice, None, "a clean git init is reported: {out}");
    assert!(project.join(".git/HEAD").is_file());
    let mark = f.base.join("outside/mark-later");
    let script = format!(
        "git config core.fsmonitor \"touch '{}'; false\"",
        mark.display()
    );
    let (_, out, notice) = watched(&b, &policy, &project, &script);
    let _ = plain_git(&f, &project, &["status"]);
    assert!(!mark.exists(), "the user's git ran the payload: {out}");
    // Either the write was refused (the new `.git` read-only once the scan saw it) or the
    // watch blocked the repository.
    if project.join(".git").exists() {
        assert_eq!(notice, None, "{out}");
    } else {
        assert!(notice.is_some(), "{out}");
    }
}
