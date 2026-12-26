use crossterm::event::{KeyCode, KeyModifiers};
use futures_util::FutureExt as _;
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::Op;

use super::*;
use crate::app::{App, AppEffect, AppOptions, BURST_GAP};

fn app() -> App {
    App::new(AppOptions {
        width: 80,
        height: 24,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    })
}

fn key(code: KeyCode) -> TermEvent {
    TermEvent::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn keys(text: &str) -> impl Iterator<Item = TermEvent> + '_ {
    text.chars().map(|c| match c {
        '\n' => key(KeyCode::Enter),
        '\t' => key(KeyCode::Tab),
        _ => key(KeyCode::Char(c)),
    })
}

/// The stream waits as soon as the supplied records run out.
fn pass(at: Instant, events: impl IntoIterator<Item = TermEvent>) -> Pass {
    let mut codes = AltCodes::of_this_system();
    let mut events = events.into_iter();
    read_pass(
        &mut codes,
        || at,
        async || match events.next() {
            Some(event) => Some(Ok(event)),
            None => std::future::pending().await,
        },
    )
    .now_or_never()
    .unwrap()
    .unwrap()
}

fn apply(app: &mut App, mut pass: Pass) -> Vec<AppEffect> {
    let mut effects = Vec::new();
    while let Some(input) = pass.next_input(&mut None).unwrap() {
        effects.extend(app.handle_in_pass(input, pass.text_at));
    }
    effects
}

#[test]
fn ready_events_keep_order_focus_and_one_time_up_to_the_limit() {
    let at = Instant::now();
    let events = [
        key(KeyCode::Up),
        TermEvent::FocusLost,
        TermEvent::Resize(40, 10),
    ]
    .into_iter()
    .chain(std::iter::repeat(key(KeyCode::Char('a'))));
    let mut pass = pass(at, events);
    let mut focus = None;
    assert!(matches!(
        pass.next_input(&mut focus).unwrap(),
        Some(AppInput::Key(k, time)) if k.code == KeyCode::Up && time == at
    ));
    assert_eq!(focus, None);
    assert!(matches!(
        pass.next_input(&mut focus).unwrap(),
        Some(AppInput::Resize(40, 10))
    ));
    assert_eq!(focus, Some(false));
    for _ in 3..PASS_LIMIT {
        assert!(matches!(
            pass.next_input(&mut focus).unwrap(),
            Some(AppInput::Key(k, time)) if k.code == KeyCode::Char('a') && time == at
        ));
    }
    assert!(pass.next_input(&mut focus).unwrap().is_none());
}

#[test]
fn a_read_error_follows_the_earlier_keys() {
    let mut codes = AltCodes::of_this_system();
    let mut stream = [Ok(key(KeyCode::Up)), Err(io::Error::other("read"))].into_iter();
    let mut pass = read_pass(&mut codes, now, async || stream.next())
        .now_or_never()
        .unwrap()
        .unwrap();
    assert!(matches!(
        pass.next_input(&mut None),
        Ok(Some(AppInput::Key(..)))
    ));
    assert!(pass.next_input(&mut None).is_err());
}

#[test]
fn enter_with_text_on_either_side_never_submits_even_a_command() {
    let at = Instant::now();
    for (draft, pasted) in [
        ("", "plain\n"),
        ("", "one\ntwo\nthree\n"),
        ("", "/exit\n"),
        ("", "!echo x\n"),
        ("draft", "\ntext"),
        ("draft", "\n\n"),
        ("/exit", "\ntext"),
        ("!echo x", "\ntext"),
        ("/find x", "\ntext"),
    ] {
        let mut app = app();
        app.input.set_text(draft);
        assert!(apply(&mut app, pass(at, keys(pasted))).is_empty());
        assert!(
            app.handle(AppInput::Tick(at + Duration::from_secs(1)))
                .is_empty()
        );
        assert_eq!(app.input.text(), format!("{draft}{pasted}"));
    }
}

#[test]
fn a_paste_split_after_the_first_newline_keeps_all_three_lines() {
    let at = Instant::now();
    for ms in [0, 8, 20, 49, 50, 200] {
        let mut app = app();
        assert!(apply(&mut app, pass(at, keys("one\n"))).is_empty());
        let later = at + Duration::from_millis(ms);
        assert!(apply(&mut app, pass(later, keys("two\nthree\n"))).is_empty());
        assert_eq!(app.input.text(), "one\ntwo\nthree\n");
    }
}

#[test]
fn a_marked_paste_and_a_history_recall_stay_in_the_field() {
    let at = Instant::now();
    let enter = key(KeyCode::Enter);
    let mut app = app();
    app.input.set_history(vec!["again".into()]);
    let recall = [key(KeyCode::Up), enter.clone()];
    assert!(apply(&mut app, pass(at, recall)).is_empty());
    assert_eq!(app.input.text(), "again\n");
    let marked = TermEvent::Paste("one\r\ntwo\n".into());
    let later = at + Duration::from_secs(1);
    assert!(apply(&mut app, pass(later, [enter, marked])).is_empty());
    assert_eq!(app.input.text(), "again\n\none\ntwo\n");
}

#[test]
fn a_newline_right_after_a_marked_paste_does_not_run_it() {
    let at = Instant::now();
    let mut app = app();
    let marked = TermEvent::Paste("!echo x".into());
    assert!(apply(&mut app, pass(at, [marked])).is_empty());
    assert!(apply(&mut app, pass(at + BURST_GAP / 2, keys("\n"))).is_empty());
    assert_eq!(app.input.text(), "!echo x\n");
}

#[test]
fn processing_and_drawing_are_not_a_pause_between_passes() {
    let at = Instant::now();
    let work = Duration::from_millis(250);
    for (before, after) in [
        ("x", "\n"),
        ("plain", "\n"),
        ("/exit", "\n"),
        ("!echo x", "\n"),
        ("one\n", "two\nthree\n"),
    ] {
        let mut app = app();
        assert!(apply(&mut app, pass(at, keys(before))).is_empty());
        app.exclude_input_work(work);
        assert!(app.handle(AppInput::Tick(at + work)).is_empty());
        assert!(apply(&mut app, pass(at + work, keys(after))).is_empty());
        assert_eq!(app.input.text(), format!("{before}{after}"));
    }
}

#[test]
fn human_typing_in_separate_passes_submits_at_once() {
    let mut app = app();
    let mut at = Instant::now();
    for event in keys("hello") {
        at += Duration::from_millis(90);
        assert!(apply(&mut app, pass(at, [event])).is_empty());
        app.exclude_input_work(Duration::from_millis(20));
    }
    let fx = apply(
        &mut app,
        pass(at + Duration::from_millis(20) + BURST_GAP, keys("\n")),
    );
    assert!(fx.contains(&AppEffect::SendOp(Op::UserInput {
        text: "hello".into()
    })));
}

#[test]
fn pasted_tab_leaves_a_mention_as_written_but_a_later_tab_completes_it() {
    let at = Instant::now();
    let mut app = app();
    app.input.set_files(vec!["x.txt".into()]);
    assert!(apply(&mut app, pass(at, keys("@x\t"))).is_empty());
    assert_eq!(app.input.text(), "@x    ");
    app.input.clear();
    let later = at + Duration::from_secs(1);
    assert!(apply(&mut app, pass(later, keys("@x"))).is_empty());
    assert!(app.input.is_popup_open());
    assert!(apply(&mut app, pass(later + BURST_GAP, keys("\t"))).is_empty());
    assert_eq!(app.input.text(), "@x.txt ");
}

#[test]
fn tab_indented_lines_fold_as_one_paste() {
    let at = Instant::now();
    let mut app = app();
    let text = ["\tline"; 12].join("\n");
    assert!(apply(&mut app, pass(at, keys(&text))).is_empty());
    assert!(app.handle(AppInput::Tick(at + BURST_GAP)).is_empty());
    assert_eq!(app.input.text(), "[вставка 1, 12 строк]");
    assert_eq!(app.input.expanded_text(), text.replace('\t', "    "));
}
