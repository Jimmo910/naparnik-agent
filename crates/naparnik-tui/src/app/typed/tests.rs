use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::loops::{LoopLimits, LoopPace};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::queue::MessageQueue;
use naparnik_core::server_offers::ResourceHint;

use crate::app::{App, AppEffect, AppInput, AppOptions, BURST_GAP};
use crate::host::HostRequest;

/// Pasted: a mention of a resource, of a file and of a picture.
const LOG: &str = "log: @srv:memo://a and @src/main.rs and @shot.png end";

/// An app that offers a resource after `@`.
fn app() -> App {
    let mut app = App::new(AppOptions {
        width: 80,
        height: 20,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    app.input.set_resources(vec![ResourceHint {
        word: "srv:memo://a".into(),
        label: "srv:memo://a".into(),
        about: String::new(),
        unfinished: false,
    }]);
    app
}

fn paste(app: &mut App, text: &str) {
    app.handle(AppInput::Paste(text.into()));
}

/// A key long after the one before.
fn press(app: &mut App, code: KeyCode) -> Vec<AppEffect> {
    app.last_key = None;
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    app.handle(AppInput::Key(key, Instant::now()))
}

fn write(app: &mut App, text: &str) {
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
}

/// Sends what the field holds, or takes the entry of an open list.
fn enter(app: &mut App) -> Vec<AppEffect> {
    press(app, KeyCode::Enter)
}

/// The keys of a paste as Windows gives them.
fn paste_as_keys(app: &mut App, text: &str) {
    let mut at = Instant::now();
    app.last_key = None;
    for c in text.chars() {
        at += BURST_GAP / 4;
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        app.handle(AppInput::Key(key, at));
    }
}

/// The ops that carry messages, each as `typed: ...` or `message: ...`.
fn ops(fx: &[AppEffect]) -> Vec<String> {
    let op = |effect: &AppEffect| match effect {
        AppEffect::SendOp(Op::Typed { words }) => Some(format!("typed: {words}")),
        AppEffect::SendOp(Op::UserInput { text } | Op::Btw { text }) => {
            Some(format!("message: {text}"))
        }
        _ => None,
    };
    fx.iter().filter_map(op).collect()
}

fn end_of_turn(app: &mut App, end: Event) -> Vec<AppEffect> {
    app.handle(AppInput::Engine(end))
}

fn completed() -> Event {
    Event::TurnCompleted {
        last_message_uuid: None,
        denied_calls: 0,
        executed_calls: 0,
        stopped_by_user: false,
    }
}

/// The same mention typed beside the paste is the user's; the message itself stays whole.
#[test]
fn a_paste_names_nothing_and_what_is_typed_beside_it_does() {
    let mut app = app();
    write(&mut app, "why? ");
    paste(&mut app, LOG);
    let fx = enter(&mut app);
    assert_eq!(
        ops(&fx),
        ["typed: why? \n", &format!("message: why? {LOG}")]
    );
    let about_pictures =
        |e: &AppEffect| matches!(e, AppEffect::Host(HostRequest::FilesForMessage(_)));
    assert!(!fx.iter().any(about_pictures), "{fx:?}");

    paste(&mut app, LOG);
    write(&mut app, " @srv:memo://a @shot.png");
    let fx = enter(&mut app);
    assert_eq!(ops(&fx)[0], "typed: \n @srv:memo://a @shot.png");
    assert!(!fx.iter().any(about_pictures), "{fx:?}");

    // Without a paste, and with one that names nothing, there is nothing to tell.
    write(&mut app, "see @srv:memo://a ");
    paste(&mut app, "only text");
    let message = "message: see @srv:memo://a only text";
    assert_eq!(ops(&enter(&mut app)), [message]);
}

#[test]
fn a_tab_in_a_pasted_mention_never_takes_the_highlighted_resource() {
    let mut app = app();
    let at = Instant::now();
    for code in [KeyCode::Char('@'), KeyCode::Char('s')] {
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        assert!(app.handle(AppInput::Key(key, at)).is_empty());
    }
    assert!(app.input.is_popup_open());
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    assert!(app.handle(AppInput::Key(tab, at)).is_empty());
    assert_eq!(app.input.text(), "@s    ");
    assert!(!app.input.is_popup_open());
    assert_eq!(
        ops(&confirm_paste(&mut app)),
        ["typed: \n", "message: @s    "]
    );
}

#[test]
fn a_folded_paste_and_one_typed_as_keys_name_nothing() {
    let long = [LOG; 12].join("\n");
    let mut app = app();
    paste(&mut app, &long);
    assert!(app.input.text().starts_with("[вставка 1"));
    assert_eq!(ops(&enter(&mut app))[0], "typed: \n");
    paste_as_keys(&mut app, LOG);
    let sent = confirm_paste(&mut app);
    assert_eq!(ops(&sent), ["typed: \n", &format!("message: {LOG}")]);
}

fn confirm_paste(app: &mut App) -> Vec<AppEffect> {
    let at = Instant::now() + Duration::from_secs(1);
    let key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert!(ops(&app.handle(AppInput::Key(key, at))).is_empty());
    app.handle(AppInput::Key(key, at + crate::app::ANSWER_DELAY))
}

/// Enter after a paste that ends with an offered address sends: the list is only for an `@` the user
/// typed.
#[test]
fn a_paste_opens_no_list_and_the_chosen_entry_is_typed() {
    let text = "see @srv:memo://a";
    let message = format!("message: {text}");
    let mut app = app();
    paste(&mut app, text);
    assert_eq!(ops(&enter(&mut app)), ["typed: \n", message.as_str()]);
    paste_as_keys(&mut app, text);
    assert_eq!(
        ops(&confirm_paste(&mut app)),
        ["typed: \n", message.as_str()]
    );

    write(&mut app, "see @mem");
    assert!(ops(&enter(&mut app)).is_empty(), "taken from the list");
    assert_eq!(app.input.text(), "see @srv:memo://a ");
    assert_eq!(ops(&enter(&mut app)), [format!("{message} ")]);
}

/// The word in front of a paste is completed, the paste stays as it is, also a folded one.
#[test]
fn an_entry_chosen_in_front_of_a_paste_leaves_it_alone() {
    let line = "x.md and @srv:memo://a";
    for pasted in [line.to_owned(), [line; 12].join("\n")] {
        let mut app = app();
        paste(&mut app, &pasted);
        press(&mut app, KeyCode::Home);
        write(&mut app, "@mem");
        assert!(ops(&enter(&mut app)).is_empty(), "taken from the list");
        let message = format!("message: @srv:memo://a {pasted}");
        let expected = ["typed: @srv:memo://a \n", message.as_str()];
        assert_eq!(ops(&enter(&mut app)), expected);
    }
}

#[test]
fn a_message_that_waits_keeps_its_typed_words() {
    let mut app = app();
    let queue = MessageQueue::default();
    app.set_queue(queue.clone());
    app.handle(AppInput::Engine(Event::TurnStarted));
    for text in ["first @srv:b ", "second "] {
        write(&mut app, text);
        paste(&mut app, LOG);
        assert!(ops(&enter(&mut app)).is_empty());
    }
    let taken = queue.take_messages();
    assert_eq!(taken[1].typed.as_deref(), Some("second \n"));
    queue.put_back(taken);
    // Taken back to be edited and sent again.
    press(&mut app, KeyCode::Up);
    write(&mut app, " again");
    enter(&mut app);
    let fx = end_of_turn(&mut app, completed());
    assert_eq!(ops(&fx)[0], "typed: first @srv:b \n\n\nsecond \n again");
}

/// Up, a turn that was stopped and the external editor give back what was pasted as pasted.
#[test]
fn a_pasted_text_that_comes_back_is_still_pasted() {
    let mut app = app();
    write(&mut app, "one ");
    paste(&mut app, LOG);
    enter(&mut app);
    press(&mut app, KeyCode::Up);
    assert_eq!(ops(&enter(&mut app))[0], "typed: one \n");

    app.handle(AppInput::Engine(Event::TurnStarted));
    write(&mut app, "two ");
    paste(&mut app, LOG);
    enter(&mut app);
    write(&mut app, "draft ");
    paste(&mut app, "@srv:x");
    end_of_turn(&mut app, Event::TurnInterrupted);
    assert_eq!(app.input.text(), format!("two {LOG}\n\ndraft @srv:x"));
    app.input
        .apply_edit(&format!("changed: two {LOG}\n\ndraft @srv:x @srv:b"));
    let typed = "typed: changed: two \n\n\ndraft \n @srv:b";
    assert_eq!(ops(&enter(&mut app))[0], typed);
}

/// Of a message of an earlier run only the text is known.
#[test]
fn a_message_of_an_earlier_run_names_nothing() {
    let mut app = app();
    app.input.set_history(vec!["see @srv:memo://a".into()]);
    press(&mut app, KeyCode::Up);
    let expected = ["typed: \n", "message: see @srv:memo://a"];
    assert_eq!(ops(&enter(&mut app)), expected);
}

/// A line deleted from a folded paste in the external editor: the others stay pasted.
#[test]
fn a_paste_trimmed_in_the_external_editor_is_still_pasted() {
    let line = "at @srv:memo://a";
    let mut app = app();
    write(&mut app, "why? ");
    paste(&mut app, &[line; 12].join("\n"));
    let edited = format!("why? {}\n@srv:memo://a", [line; 11].join("\n"));
    app.input.apply_edit(&edited);
    // The user's own address at the end has the list open.
    assert!(ops(&enter(&mut app)).is_empty());
    let sent = ops(&enter(&mut app));
    let typed = sent[0].strip_prefix("typed: why? ").unwrap();
    assert_eq!(typed.trim(), "@srv:memo://a");
}

#[test]
fn each_loop_repeats_with_the_words_of_its_own_command() {
    let defaults = LoopLimits::default();
    for max_loops in [1, defaults.max_loops] {
        let mut app = app();
        let limits = LoopLimits {
            max_loops,
            ..defaults
        };
        app.set_loops(limits, 97, LoopPace::new());
        write(&mut app, "/loop 1m look ");
        paste(&mut app, "@srv:memo://a");
        let first = ops(&enter(&mut app));
        assert_eq!(
            first,
            ["typed: /loop 1m look \n", "message: look @srv:memo://a"]
        );
        end_of_turn(&mut app, Event::TurnStarted);
        end_of_turn(&mut app, completed());

        write(&mut app, "/loop 2m look @srv:memo://a ");
        let second = ops(&enter(&mut app));
        if max_loops == 1 {
            assert!(second.is_empty());
        } else {
            assert_eq!(second, ["message: look @srv:memo://a"]);
            end_of_turn(&mut app, Event::TurnStarted);
            end_of_turn(&mut app, completed());
        }
        let tick = AppInput::Tick(Instant::now() + Duration::from_secs(61));
        assert_eq!(ops(&app.handle(tick)), first);
    }
}

#[test]
fn a_goal_and_a_loop_keep_separate_words() {
    let mut app = app();
    app.set_loops(LoopLimits::default(), 97, LoopPace::new());
    write(&mut app, "/loop 1m look @srv:memo://a ");
    let first = ops(&enter(&mut app));
    assert_eq!(first, ["message: look @srv:memo://a"]);
    end_of_turn(&mut app, Event::TurnStarted);
    end_of_turn(&mut app, completed());
    write(&mut app, "/goal look ");
    paste(&mut app, "@srv:memo://a");
    assert_eq!(ops(&enter(&mut app))[0], "typed: /goal look \n");
    end_of_turn(&mut app, Event::TurnStarted);
    end_of_turn(&mut app, completed());
    write(&mut app, "/goal stop");
    enter(&mut app);
    let tick = AppInput::Tick(Instant::now() + Duration::from_secs(61));
    assert_eq!(ops(&app.handle(tick)), first);
}

#[test]
fn the_text_of_a_command_and_of_a_loop_is_told_from_a_paste_too() {
    let mut app = app();
    write(&mut app, "/btw @srv:b ");
    paste(&mut app, LOG);
    let fx = enter(&mut app);
    let message = format!("message: @srv:b {LOG}");
    assert_eq!(ops(&fx), ["typed: /btw @srv:b \n", message.as_str()]);

    let mut app = self::app();
    app.set_loops(LoopLimits::default(), 97, LoopPace::new());
    write(&mut app, "/loop 1m look ");
    paste(&mut app, LOG);
    let mut fx = enter(&mut app);
    let start = Instant::now();
    for run in 1..=2 {
        let expected = ["typed: /loop 1m look \n", &format!("message: look {LOG}")];
        assert_eq!(ops(&fx), expected, "{run}");
        end_of_turn(&mut app, Event::TurnStarted);
        end_of_turn(&mut app, completed());
        fx = app.handle(AppInput::Tick(start + Duration::from_secs(run * 61)));
    }
}
