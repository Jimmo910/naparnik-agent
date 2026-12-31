//! A patch made in another project than the session works in now: in a copy for `--worktree` that is
//! gone, or in the original of the copy. What counts is the project the files go into.

#![cfg(test)]

use std::path::{Path, PathBuf};

use naparnik_core::protocol::CallStatus;

use super::code::{SESSION, calls, git, repository};
use super::support::{MODULE, locked_dump};
use super::*;

const EDIT: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n\
                    @@ -1,2 +1,2 @@\n one\n-two\n+patched\n";

/// Saves `patch` of `file` as agent-1 of the session, made in the project at `top`.
fn saved(tmp: &Path, top: &Path, file: &str, patch: &str) {
    saved_files(tmp, top, &[file], patch);
}

fn saved_files(tmp: &Path, top: &Path, files: &[&str], patch: &str) {
    let dir = tmp.join("data/agents").join(SESSION);
    std::fs::create_dir_all(&dir).unwrap();
    let record = json!({"partial": false, "applied": false, "top": top, "files": files});
    std::fs::write(dir.join("agent-1.patch"), patch).unwrap();
    std::fs::write(dir.join("agent-1.json"), record.to_string()).unwrap();
}

/// The two projects a patch may come from: one that is gone, and one that is there.
fn others(tmp: &Path) -> [PathBuf; 2] {
    let there = tmp.join("original");
    std::fs::create_dir_all(there.join(".git")).unwrap();
    [tmp.join("gone"), there]
}

fn apply_only() -> Fake {
    let apply = call("p1", "apply_agent_patch", &json!({"agent": "agent-1"}));
    Fake::new(vec![(PARENT, vec![calls(vec![apply]), say("Итог.")])])
}

fn apply_error(events: &[Event]) -> &str {
    let shown = events.iter().find_map(|event| match event {
        Event::ToolCallFinished {
            call_id,
            status: CallStatus::Error,
            output_preview,
            ..
        } if call_id == "p1" => Some(output_preview),
        _ => None,
    });
    shown.expect("error mark for p1")
}

fn marked_applied(session: &Session) -> bool {
    let data = session.tmp.path().join("data");
    let root = session.root();
    let off = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, SESSION, &root, &root, off);
    store.load("agent-1").unwrap().applied
}

/// The dry run succeeds. Git writes the edit before it fails to create the second file.
#[cfg(unix)]
#[tokio::test]
async fn a_write_error_leaves_the_project_in_doubt_and_the_patch_unmarked() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = repository();
    let root = tmp.path().join("proj").canonicalize().unwrap();
    let dir = root.join("ro");
    fs::create_dir(&dir).unwrap();
    let allow = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o555);
    if fs::write(dir.join("probe"), "").is_ok() {
        // A privileged user can still write here.
        allow(0o755);
        return;
    }
    let patch = format!(
        "{EDIT}diff --git a/ro/new b/ro/new\nnew file mode 100644\n--- /dev/null\n+++ b/ro/new\n\
         @@ -0,0 +1 @@\n+new\n"
    );
    saved_files(tmp.path(), &root, &["src/a.rs", "ro/new"], &patch);
    let mut session = Session::start_in(tmp, apply_only(), &Options::default());
    let events = session.turn_git().await;
    allow(0o755);
    assert_eq!(fs::read(root.join("src/a.rs")).unwrap(), b"one\npatched\n");
    assert!(!dir.join("new").exists());
    let answer = result(&session);
    assert_eq!(answer.status, ToolStatus::Error, "{answer:?}");
    let model = text_of(&answer);
    let shown = apply_error(&events);
    assert!(model.contains("may have written"), "{model}");
    assert!(model.contains("Inspect the files"), "{model}");
    assert!(shown.contains("состояние проекта неизвестно"), "{shown}");
    assert!(shown.contains("Проверьте файлы"), "{shown}");
    for message in [model, shown] {
        assert!(message.contains("src/a.rs, ro/new"), "{message}");
        // Git's own diagnostic names the failed file too. Its wording varies by version.
        assert!(message.matches("ro/new").count() >= 2, "{message}");
    }
    assert!(!marked_applied(&session));
}

/// Git writes from the top. The patch replaces the session's subdirectory with a file, so Git
/// cannot start there again to verify the write.
#[tokio::test]
async fn an_unverified_patch_is_reported_as_an_error_and_marked_applied() {
    let tmp = project();
    let top = tmp.path();
    git(top, &["init", "-q"]);
    git(top, &["config", "core.autocrlf", "false"]);
    git(top, &["add", "proj"]);
    git(top, &["commit", "-qm", "first"]);
    let patch = "diff --git a/proj/src/a.rs b/proj/src/a.rs\n\
                 deleted file mode 100644\n--- a/proj/src/a.rs\n+++ /dev/null\n\
                 @@ -1,2 +0,0 @@\n-one\n-two\n\
                 diff --git a/proj b/proj\nnew file mode 100644\n--- /dev/null\n+++ b/proj\n\
                 @@ -0,0 +1 @@\n+patched\n";
    saved_files(top, top, &["proj/src/a.rs", "proj"], patch);
    let mut session = Session::start_in(tmp, apply_only(), &Options::default());
    let events = session.turn_git().await;
    assert_eq!(std::fs::read(session.root()).unwrap(), b"patched\n");
    let answer = result(&session);
    assert_eq!(answer.status, ToolStatus::Error, "{answer:?}");
    let model = text_of(&answer);
    for part in [
        "written into the project",
        "not verified",
        "Do not apply it again",
    ] {
        assert!(model.contains(part), "{part}: {model}");
    }
    let shown = apply_error(&events);
    assert!(
        shown.contains("уже в проекте") && shown.contains("не проверил"),
        "{shown}"
    );
    assert!(marked_applied(&session));
}

/// The question names the other project also when nothing else is asked; a rule about a file of the
/// present project holds.
#[tokio::test]
async fn a_patch_from_another_project_is_asked_about_and_keeps_to_the_rules_here() {
    for n in 0..2 {
        for denied in [true, false] {
            let tmp = repository();
            let top = others(tmp.path())[n].clone();
            saved(tmp.path(), &top, "src/a.rs", EDIT);
            let deny = denied.then(|| "edit_file(src/a.rs)".to_owned());
            let options = Options {
                confirmations: Confirmations::SkipAll,
                rules: PermissionRules {
                    allow: vec!["apply_agent_patch".into()],
                    deny: deny.into_iter().collect(),
                    ..PermissionRules::default()
                },
                ..Options::default()
            };
            let mut session = Session::start_in(tmp, apply_only(), &options);
            let asked = session.asked(Decision::Allow).await;
            let from = naparnik_core::permissions::shown_root(&top);
            assert!(asked.reason.contains(&from), "{}", asked.reason);
            assert_eq!(questions(&session.turn_git().await), 0);
            let result = result(&session);
            let text = std::fs::read_to_string(session.root().join("src/a.rs")).unwrap();
            if denied {
                assert_eq!(result.status, ToolStatus::Error, "{result:?}");
                assert!(text_of(&result).contains("src/a.rs"), "{result:?}");
                assert_eq!(text, "one\ntwo\n");
            } else {
                assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
                assert_eq!(text, "one\npatched\n");
            }
        }
    }
}

/// The object is locked in the present project; the other one has no 1C configuration at all.
#[tokio::test]
async fn a_patch_from_another_project_does_not_get_round_the_vendor_lock() {
    let patch = format!(
        "diff --git a/{MODULE} b/{MODULE}\nnew file mode 100644\n--- /dev/null\n+++ b/{MODULE}\n\
         @@ -0,0 +1 @@\n+x\n"
    );
    for n in 0..2 {
        let tmp = repository();
        locked_dump(&tmp.path().join("proj"));
        let top = others(tmp.path())[n].clone();
        saved(tmp.path(), &top, MODULE, &patch);
        let mut session = Session::start_in(tmp, apply_only(), &Options::default());
        let asked = session.asked(no()).await;
        let from = naparnik_core::permissions::shown_root(&top);
        for part in ["Catalogs/Goods", from.as_str()] {
            assert!(asked.reason.contains(part), "{part}: {}", asked.reason);
        }
        session.turn().await;
        assert_eq!(result(&session).status, ToolStatus::Rejected);
        assert!(!session.root().join(MODULE).exists());
    }
}

/// Git would put the files elsewhere than they were checked (`core.worktree`): the refusal names
/// both directories.
#[tokio::test]
async fn a_patch_is_refused_when_git_has_another_top() {
    let tmp = repository();
    let (root, other) = (tmp.path().join("proj"), tmp.path().join("other"));
    std::fs::create_dir(&other).unwrap();
    git(&root, &["config", "core.worktree", other.to_str().unwrap()]);
    let root = root.canonicalize().unwrap();
    let other = other.canonicalize().unwrap();
    saved(tmp.path(), &root, "src/a.rs", EDIT);
    let mut session = Session::start_in(tmp, apply_only(), &Options::default());
    let events = session.turn_git().await;
    let result = result(&session);
    assert_eq!(result.status, ToolStatus::Error, "{result:?}");
    let model = text_of(&result);
    let screen = apply_error(&events);
    assert!(model.contains("the patch was not applied"), "{model}");
    assert!(screen.contains("патч не применён"), "{screen}");
    assert!(!marked_applied(&session));
    for dir in [&root, &other] {
        let shown = naparnik_core::permissions::shown_root(dir);
        assert!(model.contains(&shown), "{shown}: {result:?}");
    }
    let text = std::fs::read_to_string(root.join("src/a.rs")).unwrap();
    assert_eq!(text, "one\ntwo\n");
}

/// The project is a copy for `--worktree`, whose `.git` is a file: its own patch is not foreign.
#[tokio::test]
async fn a_patch_of_the_present_copy_is_applied_without_a_question() {
    let tmp = repository();
    let (first, root) = (tmp.path().join("first"), tmp.path().join("proj"));
    std::fs::rename(&root, &first).unwrap();
    let args = ["worktree", "add", "-q", "--detach"];
    git(&first, &[&args[..], &[root.to_str().unwrap()]].concat());
    saved(tmp.path(), &root.canonicalize().unwrap(), "src/a.rs", EDIT);
    let mut session = Session::start_in(tmp, apply_only(), &Options::default());
    assert_eq!(questions(&session.turn_git().await), 0);
    let result = result(&session);
    assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
}
