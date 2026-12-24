use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::loops::{LoopLimits, LoopPace};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::queue::MessageQueue;

use crate::app::{App, AppEffect, AppInput, AppOptions, BURST_GAP};
use crate::host::HostRequest;

/// Pasted: a mention of a resource, of a file and of a picture.
const LOG: &str = "log: @srv:memo://a and @src/main.rs and @shot.png end";

fn app() -> App {
    App::new(AppOptions {
        width: 80,
        height: 20,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    })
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

/// Sends what the field holds; a list of completions is closed first.
fn enter(app: &mut App) -> Vec<AppEffect> {
    if app.input.is_popup_open() {
        press(app, KeyCode::Esc);
    }
    press(app, KeyCode::Enter)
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
    let about_pictures = |e: &AppEffect| matches!(e, AppEffect::Host(HostRequest::Pictures(_)));
    assert!(!fx.iter().any(about_pictures), "{fx:?}");

    paste(&mut app, LOG);
    write(&mut app, " @srv:memo://a @shot.png");
    let fx = enter(&mut app);
    assert_eq!(ops(&fx)[0], "typed: \n @srv:memo://a @shot.png");
    let shot = HostRequest::Pictures(vec!["shot.png".into()]);
    assert!(fx.contains(&AppEffect::Host(shot)), "{fx:?}");

    // Without a paste, and with one that names nothing, there is nothing to tell.
    write(&mut app, "see @srv:memo://a ");
    paste(&mut app, "only text");
    let message = "message: see @srv:memo://a only text";
    assert_eq!(ops(&enter(&mut app)), [message]);
}

#[test]
fn a_folded_paste_and_one_typed_as_keys_name_nothing() {
    let long = [LOG; 12].join("\n");
    let mut app = app();
    paste(&mut app, &long);
    assert!(app.input.text().starts_with("[вставка 1"));
    assert_eq!(ops(&enter(&mut app))[0], "typed: \n");
    // As Windows gives it.
    let mut at = Instant::now();
    app.last_key = None;
    for c in LOG.chars() {
        at += BURST_GAP / 4;
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        app.handle(AppInput::Key(key, at));
    }
    let sent = enter(&mut app);
    assert_eq!(ops(&sent), ["typed: \n", &format!("message: {LOG}")]);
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
