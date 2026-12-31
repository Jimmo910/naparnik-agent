//! By-products of tools are not moved into the project: every report says so and names them.

#![cfg(test)]

use super::code::{apply, calls, one_coder, repository, write};
use super::*;

const FOR_MODEL: &str = "left out of the patch, files: 2 (src/__pycache__/). ";
const FOR_SCREEN: &str = "побочные файлы программ в патч не взяты, файлов: 2 (src/__pycache__/)";

/// What a run of Python leaves in a project without `.gitignore`.
fn by_products() -> Vec<(String, String, String)> {
    vec![
        write("b1", "src/__pycache__/a.pyc", "code\n"),
        write("b2", "src/__pycache__/b.pyc", "code\n"),
    ]
}

#[tokio::test]
async fn the_reports_name_the_by_products_that_are_not_in_the_patch() {
    let agent = vec![
        calls(by_products()),
        calls(vec![write("w1", "src/new.rs", "new\n")]),
        say("Сделал."),
    ];
    let parent = vec![calls(vec![apply("p1", "agent-1")]), say("Итог.")];
    let fake = one_coder(agent, parent);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    let events = session.turn_git().await;
    for report in [0, 1] {
        let result = session.fake.results(PARENT, report).remove(0);
        assert_eq!(result.status, ToolStatus::Ok, "{result:?}");
        assert!(text_of(&result).contains(FOR_MODEL), "{result:?}");
    }
    let made = result(&session);
    let changed = "copy only: src/new.rs +1 -0\n";
    assert!(text_of(&made).contains(changed), "{made:?}");
    let progress = progress_of(&events, "c1");
    let last = "готово, изменено файлов: 1, патч agent-1";
    assert_eq!(progress.last().map(String::as_str), Some(last));
    let shown = format!("{events:?}");
    assert_eq!(shown.matches(FOR_SCREEN).count(), 2, "{shown}");
    let new = std::fs::read_to_string(session.root().join("src/new.rs")).unwrap();
    assert_eq!(new, "new\n");
    assert!(!session.root().join("src/__pycache__").exists());
    session.no_copies().await;
}

#[tokio::test]
async fn an_agent_that_left_only_by_products_has_no_patch_and_names_them() {
    let agent = vec![calls(by_products()), say("Проверил.")];
    let fake = one_coder(agent, vec![say("Итог.")]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    session.turn_git().await;
    let result = result(&session);
    let text = text_of(&result);
    assert!(text.contains("there is no patch\n"), "{text}");
    assert!(text.contains(FOR_MODEL), "{text}");
    session.no_copies().await;
}

/// Nobody reads the result of an interrupted call.
#[tokio::test]
async fn the_user_learns_about_the_by_products_of_an_interrupted_agent() {
    let fake = one_coder(vec![calls(by_products()), Reply::Hang], vec![]);
    let mut session = Session::start_in(repository(), fake, &Options::default());
    while session.fake.sent("task-1").len() < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    session.op(Op::Interrupt);
    let told = |e: &Event| matches!(e, Event::Notice { message } if message.ends_with(FOR_SCREEN));
    session.until_git(told).await;
    session.no_copies().await;
}
