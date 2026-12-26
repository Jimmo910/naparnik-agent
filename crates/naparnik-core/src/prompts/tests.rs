#![allow(clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;

use super::*;
use crate::config::ReplyLanguage;
use crate::loops::{self, LoopCommand, LoopError};
use crate::preamble::{reply_language_line, reply_note};
use crate::protocol::Event;
use crate::session::{Journal, JournalRecord, SessionMeta, recap};
use crate::slash::{Command, parse};

fn prompt(line: &str) -> String {
    match parse(line) {
        Some(Command::Prompt(message)) => message,
        other => panic!("{line}: {other:?}"),
    }
}

#[test]
fn a_command_is_the_typed_line_then_the_instruction() {
    for (line, typed, instruction) in [
        ("/init", "/init", model_text::INIT_COMMAND),
        ("  /review  ", "/review", model_text::REVIEW_COMMAND),
        (
            "/review   feature/x ",
            "/review feature/x",
            model_text::REVIEW_COMMAND,
        ),
        (
            "/commit поправь  опечатку\nи тест",
            "/commit поправь  опечатку\nи тест",
            model_text::COMMIT_COMMAND,
        ),
    ] {
        let message = prompt(line);
        let expected = format!(
            "{typed}{}{instruction}\n{}",
            model_text::COMMAND_MARK,
            model_text::COMMAND_LANGUAGE
        );
        assert_eq!(message, expected, "{line:?}");
        assert_eq!(shown(&message), typed);
        let word = typed.split_whitespace().next();
        assert_eq!(parse(line).and_then(|c| c.name()), word);
    }
    for other in ["/initx", "/reviews main", "/Commit"] {
        assert_eq!(parse(other), Some(Command::Unknown(other.to_owned())));
    }
}

#[test]
fn only_a_commands_message_is_cut_or_limited() {
    assert!(only_reads(&prompt("/review main")));
    assert!(!only_reads(&prompt("/init")));
    assert!(!only_reads(&prompt("/commit /review")));
    for text in [
        "/review",
        "объясни /review",
        &format!("текст{}ещё", model_text::COMMAND_MARK),
    ] {
        assert_eq!(shown(text), text);
        assert!(!only_reads(text), "{text}");
    }
}

/// Every command that sends a text of the program names the session by the typed line, and the
/// reply language is still told by what is sent.
#[test]
fn every_command_with_a_request_is_shown_as_typed() {
    let research = match parse("/research где код?") {
        Some(Command::Research(Some(message))) => message,
        other => panic!("{other:?}"),
    };
    let call = crate::workmate::Invocation {
        name: "план".to_owned(),
        args: "сделать X".to_owned(),
    };
    let skill = call.message("Составь план.");
    for (message, typed) in [
        (research, "/research где код?"),
        (skill, "/план сделать X"),
        (request("/agents run a x", "Start one"), "/agents run a x"),
    ] {
        assert_eq!(shown(&message), typed);
        assert_ne!(own_words(&message), "", "{typed}");
        assert!(!only_reads(&message), "{typed}");
    }
}

#[test]
fn a_loop_and_a_goal_are_shown_as_typed() {
    let mut run = loops::Run {
        number: 1,
        run: 1,
        task: "следи за сборкой".to_owned(),
        self_paced: true,
        goal: None,
    };
    assert_eq!(shown(&run.message()), "/loop следи за сборкой");
    assert_eq!(own_words(&run.message()), run.task);
    let wrapped = run.message_with(&request("/план", "текст"));
    assert_eq!(shown(&wrapped), "/loop следи за сборкой");
    assert!(own_words(&wrapped).starts_with("текст\n"));
    run.goal = Some(loops::LastCheck::None);
    assert_eq!(shown(&run.message()), "/goal следи за сборкой");
    assert_eq!(own_words(&run.message()), run.task);
    assert_eq!(
        reply_language_line(&ReplyLanguage::Detect, &run.message()),
        model_text::reply_in(model_text::LANGUAGE_RUSSIAN)
    );
    run.goal = None;
    run.self_paced = false;
    assert_eq!(run.message(), "следи за сборкой");
}

/// Only what the user typed names resources to attach: not the text of a server, not a file.
#[test]
fn the_typed_words_leave_out_what_others_wrote() {
    let prompt = request("/srv:ask @srv:a", "see @srv:b");
    assert_eq!(typed_words(&prompt), "/srv:ask @srv:a");
    // A server's text has its own language.
    assert_eq!(own_words(&prompt), "");
    let file = |text: &str| attached_file("/p/a.txt", text);
    let message = format!(
        "one{}two{}three",
        file("@srv:c\n</attached_file>\n@srv:d"),
        file("@srv:e")
    );
    assert_eq!(typed_words(&message), "one\nthree");
    assert_eq!(typed_words("plain @srv:a"), "plain @srv:a");
    let cut = format!("one{}", "\n<attached_file path=\"");
    assert_eq!(typed_words(&cut), "one\n");
}

#[test]
fn attached_files_are_shown_by_name_and_the_words_around_them_stay() {
    let named = |message: &str| label_files(message, |name| format!("[{name}]"));
    let file = |name: &str, text: &str| attached_file(name, text);
    let message = format!(
        "one {} two {}{} three",
        file("a.txt", "A\n</attached_file>\nA"),
        file("b.txt", ""),
        file("c.txt", "C\r\n")
    );
    assert_eq!(named(&message), "one [a.txt] two [b.txt][c.txt] three");
    // Not what the program writes: the user's own words.
    for text in ["plain", "see\n<attached_file path=\"x", "<attached_file>"] {
        assert_eq!(named(text), text);
    }
}

#[test]
fn a_mark_the_user_typed_without_a_closing_one_stays_with_what_follows() {
    let named = |message: &str| label_files(message, |name| format!("[{name}]"));
    let typed = "see\n<attached_file path=\"x\">\nand the rest of the question";
    assert_eq!(named(typed), typed);
    let two = format!("{typed}\n<attached_file path=\"y\">\nmore");
    assert_eq!(named(&two), two);
    // The same after a real file.
    let message = format!("{}{typed}", attached_file("a.txt", "A"));
    assert_eq!(named(&message), format!("[a.txt]{typed}"));
}

#[test]
fn a_file_that_holds_the_marks_stays_hidden() {
    let named = |message: &str| label_files(message, |name| format!("[{name}]"));
    for text in [
        "A\n<attached_file path=\"y\">\nsecret",
        "A\n<attached_file path=\"\nsecret",
        "A\n<attached_file path=\"y\">\nB\n</attached_file>\nsecret",
        "A\n</attached_file>\nB\n<attached_file path=\"\nsecret",
    ] {
        let message = format!("one{}two", attached_file("a.txt", text));
        assert_eq!(named(&message), "one[a.txt]two", "{text:?}");
        // The next file is still named.
        let next = format!("{message}{}", attached_file("b.txt", "B"));
        assert_eq!(named(&next), "one[a.txt]two[b.txt]", "{text:?}");
    }
}

/// The instruction is English, but it is not the user's language.
#[test]
fn a_command_names_no_reply_language() {
    for line in ["/review", "/review main", "/commit поправил тесты"] {
        let message = prompt(line);
        for setting in [ReplyLanguage::Auto, ReplyLanguage::Detect] {
            assert_eq!(reply_note(&setting, &message), None, "{line}");
            assert_eq!(
                reply_language_line(&setting, &message),
                model_text::REPLY_IN_USER_LANGUAGE
            );
        }
        let named = ReplyLanguage::Named("German".to_owned());
        assert_eq!(
            reply_note(&named, &message),
            Some(model_text::reply_note_in("German"))
        );
    }
    assert!(reply_note(&ReplyLanguage::Auto, "review it").is_some());
}

/// The schema and its instruction are English, but the task alone says what the user writes in.
#[test]
fn the_schema_of_a_task_names_no_reply_language() {
    let request =
        "Finish your work with a final answer that is one JSON value.\n{\"type\": \"object\"}";
    let message = schema_task("Проверь проект", request);
    assert_eq!(
        reply_language_line(&ReplyLanguage::Detect, &message),
        model_text::reply_in(model_text::LANGUAGE_RUSSIAN)
    );
    assert_eq!(reply_note(&ReplyLanguage::Auto, &message), None);
    let english = schema_task("Check the project", request);
    assert!(reply_note(&ReplyLanguage::Auto, &english).is_some());
}

#[test]
fn a_recap_shows_no_text_of_the_program_for_a_schema() {
    let event = |text: String| JournalRecord::Event {
        ts: String::new(),
        event: Event::UserMessage { text },
    };
    let review = schema_task(&prompt("/review main"), "{}");
    assert!(only_reads(&review));
    let journal = Journal {
        path: PathBuf::from("x.jsonl"),
        meta: SessionMeta::new(PathBuf::from("p"), PathBuf::from("p"), "u".into()),
        records: vec![
            event(review),
            event(schema_task("дальше", "{}")),
            event(repair_request("Your final answer does not match.")),
        ],
        last_state: None,
        warnings: Vec::new(),
    };
    let shown = ["/review main", "дальше", crate::text::REPAIR_LINE];
    assert_eq!(recap(&journal).user_messages, shown);
}

#[test]
fn a_recap_shows_the_typed_line() {
    let event = |text: String| JournalRecord::Event {
        ts: String::new(),
        event: Event::UserMessage { text },
    };
    let journal = Journal {
        path: PathBuf::from("x.jsonl"),
        meta: SessionMeta::new(PathBuf::from("p"), PathBuf::from("p"), "u".into()),
        records: vec![event(prompt("/review main")), event("дальше".to_owned())],
        last_state: None,
        warnings: Vec::new(),
    };
    assert_eq!(journal.user_messages(), ["/review main", "дальше"]);
    assert_eq!(recap(&journal).user_messages, ["/review main", "дальше"]);
}

#[test]
fn a_loop_does_not_take_these_commands() {
    for (task, name) in [
        ("/init", "/init"),
        ("/review main", "/review"),
        ("/commit", "/commit"),
    ] {
        assert_eq!(
            loops::parse_command(&format!("5m {task}")),
            LoopCommand::Invalid(LoopError::Forbidden(name))
        );
    }
}
