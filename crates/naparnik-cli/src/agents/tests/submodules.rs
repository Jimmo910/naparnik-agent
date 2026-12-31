//! Changes of submodules are not moved into the project: every report says so and names them.

#![cfg(test)]

use std::path::Path;

use super::code::{apply, calls, command, git, one_coder, repository, write};
use super::*;

/// Some other commit. Git does not look for it.
const COMMIT: &str = "1111111111111111111111111111111111111111";

/// [`repository`] with the submodule `sub`, checked out in the project.
fn with_submodule() -> tempfile::TempDir {
    let tmp = repository();
    let root = tmp.path().join("proj");
    let sub = root.join("sub");
    std::fs::create_dir(&sub).unwrap();
    std::fs::write(sub.join("f.txt"), "one\n").unwrap();
    git(&sub, &["init", "-q"]);
    git(&sub, &["config", "core.autocrlf", "false"]);
    git(&sub, &["add", "."]);
    git(&sub, &["commit", "-q", "-m", "inner"]);
    let list = "[submodule \"sub\"]\n\tpath = sub\n\turl = ../sub\n";
    std::fs::write(root.join(".gitmodules"), list).unwrap();
    git(&root, &["add", ".gitmodules", "sub"]);
    git(&root, &["commit", "-q", "-m", "submodule"]);
    tmp
}

/// What the project has of its submodule.
fn submodule(root: &Path) -> [String; 4] {
    let sub = root.join("sub");
    [
        std::fs::read_to_string(root.join(".gitmodules")).unwrap(),
        git(root, &["ls-files", "--stage", "sub"]),
        git(&sub, &["rev-parse", "HEAD"]),
        git(&sub, &["status", "--porcelain"]),
    ]
}

/// The changes an agent can make to a submodule: its commit, a file in it, its removal. With what
/// the reports name.
fn changes() -> [((String, String, String), &'static str); 3] {
    let moved = format!("git update-index --cacheinfo 160000 {COMMIT} sub");
    [
        (command("s1", &moved), "sub"),
        (write("s1", "sub/f.txt", "agent\n"), "sub, sub/f.txt"),
        (command("s1", "git update-index --force-remove sub"), "sub"),
    ]
}

#[tokio::test]
async fn a_patch_without_the_changes_of_a_submodule_says_so() {
    for (change, named) in changes() {
        let case = change.2.clone();
        let agent = vec![
            calls(vec![change]),
            calls(vec![write("w1", "src/new.rs", "new\n")]),
            say("Сделал."),
        ];
        let parent = vec![calls(vec![apply("p1", "agent-1")]), say("Итог.")];
        let tmp = with_submodule();
        let before = submodule(&tmp.path().join("proj"));
        let mut session = Session::start_in(tmp, one_coder(agent, parent), &Options::default());
        session.turn_git().await;
        for report in [0, 1] {
            let result = session.fake.results(PARENT, report).remove(0);
            assert_eq!(result.status, ToolStatus::Ok, "{case}: {result:?}");
            let warning = "submodules are NOT moved into the project, no patch has them";
            let warning = format!("{warning}: {named}. ");
            assert!(text_of(&result).contains(&warning), "{case}: {result:?}");
        }
        let new = std::fs::read_to_string(session.root().join("src/new.rs")).unwrap();
        assert_eq!(new, "new\n", "{case}");
        assert_eq!(submodule(&session.root()), before, "{case}");
        session.no_copies().await;
    }
}

#[tokio::test]
async fn an_agent_that_changed_only_a_submodule_has_no_patch_and_a_warning() {
    for (change, named) in changes() {
        let case = change.2.clone();
        let agent = vec![calls(vec![change]), say("Сделал.")];
        let fake = one_coder(agent, vec![say("Итог.")]);
        let mut session = Session::start_in(with_submodule(), fake, &Options::default());
        let events = session.turn_git().await;
        let result = result(&session);
        let text = text_of(&result);
        assert!(text.contains("There is no patch"), "{case}: {text}");
        let warning = format!("no patch has them: {named}. ");
        assert!(text.contains(&warning), "{case}: {text}");
        let progress = progress_of(&events, "c1");
        let last = "готово, изменены только подмодули, патча нет";
        assert_eq!(progress.last().map(String::as_str), Some(last), "{case}");
        session.no_copies().await;
    }
}

/// Nobody reads the result of an interrupted call.
#[tokio::test]
async fn the_user_learns_about_the_submodule_of_an_interrupted_agent() {
    let agent = vec![
        calls(vec![write("w1", "sub/f.txt", "agent\n")]),
        Reply::Hang,
    ];
    let fake = one_coder(agent, vec![]);
    let mut session = Session::start_in(with_submodule(), fake, &Options::default());
    while session.fake.sent("task-1").len() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    session.op(Op::Interrupt);
    let warned = |e: &Event| {
        matches!(e, Event::Warning { message }
            if message.contains("изменения подмодулей") && message.ends_with(": sub, sub/f.txt"))
    };
    session.until_git(warned).await;
    session.no_copies().await;
}
