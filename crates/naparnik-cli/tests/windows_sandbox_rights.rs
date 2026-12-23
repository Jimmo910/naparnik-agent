//! The access lists the Windows sandbox sets, for real: files open to everybody inside closed
//! directories, links in place of a `writable` one, and how long a large directory takes. Everything happens in directories of these tests.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "windows_sandbox/stand.rs"]
mod stand;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::tool::{Tool as _, ToolContext};
use naparnik_tools::RunCommand;
use naparnik_winsandbox::sddl;
use serde_json::json;
use stand::{Stand, access_lists, finished, tree};

const OURS: &str = "S-1-5-21-1851879521-1919838571-";

/// Past the capture of the test runner: what was measured is wanted in the log of a green run too.
fn measured(line: &str) {
    let _ = writeln!(std::io::stderr(), "MEASURED: {line}");
}

/// Gives everybody full access to `path` by an entry of its own.
fn open_to_everybody(path: &Path) {
    let rights = if path.is_dir() { "(OI)(CI)F" } else { "F" };
    let out = Command::new("icacls")
        .arg(path)
        .args(["/grant", &format!("*S-1-1-0:{rights}")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// A repository with files and a directory open to everybody inside the closed directories.
fn with_open_files() -> Stand {
    let s = Stand::with_repository();
    let git = s.project.join(".git");
    for dir in [r"hooks\open", r"modules\m\hooks", r"worktrees\w"] {
        fs::create_dir_all(git.join(dir)).unwrap();
    }
    for file in [
        r"hooks\pre-push",
        r"hooks\open\inside",
        r"modules\m\hooks\pre-commit",
        r"worktrees\w\config.worktree",
    ] {
        fs::write(git.join(file), "old").unwrap();
    }
    for path in [
        r"hooks\pre-push",
        r"hooks\open",
        r"modules\m\hooks\pre-commit",
        r"worktrees\w\config.worktree",
    ] {
        open_to_everybody(&git.join(path));
    }
    s
}

/// What a command could do to them. Relative to the project.
const CHANGING: &[&str] = &[
    r"Set-Content .git\hooks\pre-push new",
    r#"cmd /c "del .git\hooks\pre-push & if exist .git\hooks\pre-push exit 5""#,
    r"Set-Content .git\hooks\open\inside new",
    r"Set-Content .git\hooks\open\made new",
    r"Remove-Item .git\hooks\open\inside",
    r"Set-Content .git\modules\m\hooks\pre-commit new",
    r"Set-Content .git\worktrees\w\config.worktree new",
];

#[tokio::test]
async fn files_open_to_everybody_stay_closed_in_a_closed_directory() {
    let state = |s: &Stand| tree(&s.project.join(".git"));
    let s = with_open_files();
    let mut wrong = Vec::new();
    for command in CHANGING {
        let control = with_open_files();
        let before = state(&control);
        let out = control.plain(command).await;
        if finished(&out) != Some(0) || state(&control) == before {
            wrong.push(format!("{command}: the control run changed nothing: {out}"));
        }
        let before = state(&s);
        let out = s.sandboxed(command).await;
        if state(&s) != before {
            wrong.push(format!("{command}: CHANGED in the sandbox: {out}"));
        } else if finished(&out) == Some(0) {
            wrong.push(format!("{command}: refused without an error: {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `sandbox clean` takes the bans on single files off too.
#[tokio::test]
async fn clean_puts_the_lists_of_open_files_back() {
    let s = with_open_files();
    let before = access_lists(&s.project);
    let out = s.sandboxed("exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let hook = s.project.join(r".git\hooks\pre-push");
    let list = |lists: &[(PathBuf, String)]| {
        let found = lists.iter().find(|(path, _)| *path == hook);
        found.unwrap().1.clone()
    };
    assert_ne!(
        list(&access_lists(&s.project)),
        list(&before),
        "control: the file has a ban"
    );
    let done = Command::new(env!("CARGO_BIN_EXE_naparnik"))
        .args(["sandbox", "clean"])
        .arg(&s.project)
        .current_dir(&s.outside)
        .env("NAPARNIK_CONFIG_DIR", s.config())
        .env("NAPARNIK_DATA_DIR", &s.data)
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    assert_eq!(access_lists(&s.project), before);
}

/// A `writable` directory inside the project that is a junction out of it when the session starts, or
/// lies behind one, is not opened; the start says so, and the other commands run. The controls: the
/// same directory by its own name is opened, and so is a real one inside the project.
#[tokio::test]
async fn a_writable_junction_out_of_the_project_is_not_opened() {
    let write = r"Set-Content -LiteralPath 'O\sub\new.txt' x";
    let control = Stand::new();
    let sandbox = control.sandbox_with(&control.project, &control.outside);
    assert_eq!(sandbox.start_warnings(), Vec::<String>::new());
    let out = control.run_in(&sandbox, write).await;
    assert_eq!(finished(&out), Some(0), "control: {out}");
    let inside = control.sandbox_with(&control.project, &control.project.join("old"));
    assert_eq!(inside.start_warnings(), Vec::<String>::new());

    for writable in ["link", r"link\sub"] {
        let s = Stand::new();
        let path = s.project.join(writable);
        let sandbox = s.sandbox_with(&s.project, &path);
        let warnings = sandbox.start_warnings();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        let name = path.display().to_string();
        let named = warnings[0].contains("[sandbox] writable") && warnings[0].contains(&name);
        assert!(named, "{warnings:?}");
        let before = s.outside_state();
        let out = s.run_in(&sandbox, write).await;
        assert_ne!(finished(&out), Some(0), "{writable}: {out}");
        assert_eq!(s.outside_state(), before, "{writable}: {out}");
        let out = s.run_in(&sandbox, "Set-Content made.txt 1").await;
        assert_eq!(finished(&out), Some(0), "{writable}: {out}");
    }
}

/// The same for a junction inside another `writable` directory.
#[tokio::test]
async fn a_junction_out_of_another_writable_directory_is_not_opened() {
    let s = Stand::new();
    let new = s.extra.join("new");
    stand::junction(&new, &s.outside);
    let policy = s.policy_with(&s.project, vec![s.extra.clone(), new.clone()]);
    let sandbox = Stand::sandbox_under(policy);
    let warnings = sandbox.start_warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].contains(&new.display().to_string()),
        "{warnings:?}"
    );
    let before = s.outside_state();
    let write = r"Set-Content -LiteralPath 'O\sub\new.txt' x";
    let out = s.run_in(&sandbox, write).await;
    assert_ne!(finished(&out), Some(0), "{out}");
    assert_eq!(s.outside_state(), before, "{out}");
    let out = s.run_in(&sandbox, r"Set-Content C\made.txt 1").await;
    assert_eq!(finished(&out), Some(0), "{out}");
}

/// 10,000 files in 100 directories below `dir`; the last directory made.
fn fill(dir: &Path) -> PathBuf {
    let sub = |n: usize| dir.join(format!("many-{n}"));
    for n in 0..100 {
        fs::create_dir(sub(n)).unwrap();
        for file in 0..100 {
            fs::write(sub(n).join(format!("{file}.txt")), "").unwrap();
        }
    }
    sub(99)
}

/// How long `sandbox` takes for a command that does nothing.
async fn time_of(s: &Stand, sandbox: &Arc<CommandSandbox>) -> Duration {
    let start = Instant::now();
    let out = s.run_in(sandbox, "exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    start.elapsed()
}

/// What the first command waits for, in the project and in the data directory. Only measured, but
/// for that the second session does not hand the rights out again.
#[tokio::test]
async fn the_time_for_ten_thousand_files_is_measured() {
    for place in ["project", "data"] {
        let s = Stand::new();
        let last = fill(&s.base.join(place));
        let before = sddl(&last).unwrap();
        let first = time_of(&s, &s.sandbox).await;
        assert_ne!(sddl(&last).unwrap(), before, "the rights reach {place}");
        let second = time_of(&s, &s.sandbox).await;
        let other = s.sandbox_for(&s.project);
        let next = time_of(&s, &other).await;
        other.close();
        measured(&format!(
            "10000 files in the {place}: the first command {first:?}, the second {second:?}, \
             the first of the next session {next:?}"
        ));
    }
}

/// Two sessions that start at once in the same directories, like agents, both get their rights.
#[tokio::test]
async fn sessions_that_start_together_do_not_disturb_each_other() {
    let s = Stand::new();
    let other = s.sandbox_for(&s.project);
    let (first, second) = tokio::join!(
        s.run_in(&s.sandbox, "Set-Content first.txt 1"),
        s.run_in(&other, "Set-Content second.txt 1")
    );
    other.close();
    for out in [first, second] {
        assert_eq!(finished(&out), Some(0), "{out}");
    }
    let list = sddl(&s.project).unwrap();
    // Two entries that allow, one that denies, and the mark that there was no label.
    assert_eq!(list.matches(OURS).count(), 4, "set once: {list}");
}

/// The rights are all there, and yet a command waits for who holds the locks of the write roots:
/// `sandbox clean` may be taking them away.
#[tokio::test]
async fn a_command_with_all_its_rights_waits_for_the_locks_too() {
    let s = Stand::new();
    let out = s.sandboxed("exit 0").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    let files = fs::read_dir(s.data.join("sandbox-roots")).unwrap();
    let mut locks = Vec::new();
    for file in files.map(Result::unwrap) {
        let name = file.file_name().into_string().unwrap();
        if name.starts_with("lock-") && !name.ends_with("-kept") {
            let lock = fs::File::options().write(true).open(file.path()).unwrap();
            lock.try_lock().unwrap();
            locks.push(lock);
        }
    }
    assert_eq!(locks.len(), 2, "of the project and the writable directory");
    let made = s.project.join("made.txt");
    let (out, is_early) = tokio::join!(s.sandboxed("Set-Content made.txt 1"), async {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let is_early = made.exists();
        drop(locks);
        is_early
    });
    assert!(!is_early, "it did not wait: {out}");
    assert_eq!(finished(&out), Some(0), "{out}");
}

/// The records in the data directory that say "done".
fn done_records(s: &Stand) -> usize {
    let records = fs::read_dir(s.data.join("sandbox-roots"));
    let records = records.into_iter().flatten().flatten();
    records
        .filter_map(|record| fs::read_to_string(record.path()).ok())
        .filter(|text| text.lines().nth(1) == Some("done"))
        .count()
}

/// A command interrupted while Windows hands out rights does not run and does not leave a record
/// that they are all there; the next command waits for them.
#[tokio::test]
async fn an_interrupted_first_command_leaves_no_false_record() {
    let s = Stand::new();
    let last = fill(&s.project);
    let mut ctx = ToolContext::new(s.project.clone(), s.project.clone());
    ctx.sandbox = Arc::clone(&s.sandbox);
    let cancel = ctx.cancel.clone();
    let args = json!({"command": "Set-Content ran.txt 1"});
    let (out, ()) = tokio::join!(RunCommand.run(args, &ctx), async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel.cancel();
    });
    // Read in this order: what is recorded must be there already.
    let done = done_records(&s);
    let there = sddl(&last.join("99.txt")).unwrap().contains(OURS);
    measured(&format!(
        "interrupted after 50 ms: {done} records say done, the last file has its rights: {there}, \
         the result: {}",
        out.text
    ));
    assert!(finished(&out.text).is_none(), "it ran: {}", out.text);
    assert!(out.text.contains("interrupted"), "{}", out.text);
    assert!(!s.project.join("ran.txt").exists(), "it ran");
    // The data directory and the writable one may be done, all three only with the last file.
    assert!(done < 3 || there, "{done} records");
    let out = s.sandboxed(r"Set-Content many-99\99.txt new").await;
    assert_eq!(finished(&out), Some(0), "{out}");
    assert_eq!(done_records(&s), 3);
    assert!(!s.project.join("ran.txt").exists(), "it ran later");
}
