use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use naparnik_core::config::{Notify, PermissionMode};
use naparnik_core::protocol::{ApprovalKind, Event, Risk};
use naparnik_core::queue::{MessageQueue, Queued};

use super::*;
use crate::app::AppInput;
use crate::terminal::{TuiOptions, app_input};

fn notifier(notify: Notify) -> Notifier {
    let env = HashMap::from([("TERM_PROGRAM".to_owned(), "WezTerm".to_owned())]);
    Notifier::new(notify, &env, Path::new("demo"))
}

fn question() -> Event {
    Event::ApprovalRequested {
        request_id: 1,
        call_id: None,
        kind: ApprovalKind::Tool,
        summary: "dir".into(),
        risk: Some(Risk::Execute),
        reason: None,
        preview: None,
        agent: None,
        reads_outside: Vec::new(),
        always: None,
    }
}

#[test]
fn what_was_switched_on_is_undone_once() {
    let state = AtomicU8::new(2);
    let mut signals = Signals::default();
    let on = signals.start(notifier(Notify::Auto), &state);
    assert_eq!(on.first(), Some(&Cmd::SaveTitle));
    assert_eq!(on.last(), Some(&Cmd::ReportFocus(true)));
    let mut off = Vec::new();
    leave(&state, |cmd| off.push(cmd.clone()));
    assert_eq!(off, [Cmd::ReportFocus(false), Cmd::RestoreTitle]);
    leave(&state, |cmd| off.push(cmd.clone()));
    assert_eq!(off.len(), 2);
    assert_eq!(state.load(Ordering::SeqCst), 2);
}

/// The external editor had the terminal: the title and the focus reports come back, the title also
/// when it is the one written before.
#[test]
fn after_another_program_everything_is_switched_on_again() {
    let state = AtomicU8::new(0);
    let mut signals = Signals::default();
    let on = signals.start(notifier(Notify::Auto), &state);
    assert!(on.iter().any(|cmd| matches!(cmd, Cmd::Title(_))), "{on:?}");
    leave(&state, |_| {});
    assert_eq!(signals.resume(&state), on);
    let mut off = Vec::new();
    leave(&state, |cmd| off.push(cmd.clone()));
    assert_eq!(off, [Cmd::ReportFocus(false), Cmd::RestoreTitle]);
}

#[test]
fn a_kept_title_is_not_emptied_and_is_written_again() {
    let state = AtomicU8::new(0);
    let mut signals = Signals::default();
    let on = signals.start(notifier(Notify::Auto), &state);
    keep_title(&state);
    let mut off = Vec::new();
    leave(&state, |cmd| off.push(cmd.clone()));
    assert_eq!(off, [Cmd::ReportFocus(false)]);
    assert_eq!(signals.resume(&state), on);
    leave(&state, |cmd| off.push(cmd.clone()));
    assert_eq!(off.last(), Some(&Cmd::RestoreTitle));
}

#[test]
fn without_signals_the_focus_is_not_asked_for() {
    let state = AtomicU8::new(0);
    let on = Signals::default().start(notifier(Notify::Off), &state);
    assert!(!on.contains(&Cmd::ReportFocus(true)), "{on:?}");
    let mut off = Vec::new();
    leave(&state, |cmd| off.push(cmd.clone()));
    assert_eq!(off, [Cmd::RestoreTitle]);
}

#[test]
fn focus_reports_are_remembered_and_never_reach_the_app() {
    let mut focused = None;
    for (event, want) in [
        (TermEvent::FocusLost, Some(false)),
        (TermEvent::Resize(80, 24), Some(false)),
        (TermEvent::FocusGained, Some(true)),
    ] {
        note_focus(&mut focused, &event);
        assert_eq!(focused, want, "{event:?}");
    }
    for event in [TermEvent::FocusGained, TermEvent::FocusLost] {
        assert!(app_input(event, Instant::now()).is_none());
    }
}

/// The turn's own time comes from the app: 25 s of it spent on a question do not make it long.
#[test]
fn the_app_s_turns_and_questions_are_signalled() {
    let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
    let mut signals = Signals::default();
    signals.start(notifier(Notify::Auto), &AtomicU8::new(0));
    signals.focused = Some(false);
    let start = Instant::now();
    let feed = |signals: &mut Signals, app: &mut App, input| {
        app.handle(input);
        signals
            .update(app)
            .into_iter()
            .filter(|cmd| !matches!(cmd, Cmd::Title(_)))
            .collect::<Vec<_>>()
    };
    let tick = |seconds| AppInput::Tick(start + Duration::from_secs(seconds));
    let done = || {
        AppInput::Engine(Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        })
    };
    let asked = [Cmd::Osc9("Напарник: нужен ваш ответ (demo)".to_owned())];
    let ended = [Cmd::Osc9("Напарник: ход закончен (demo)".to_owned())];

    for (seconds_after_answer, want) in [(27, &[][..]), (50, &ended[..])] {
        feed(&mut signals, &mut app, tick(0));
        feed(&mut signals, &mut app, AppInput::Engine(Event::TurnStarted));
        feed(&mut signals, &mut app, tick(1));
        let out = feed(&mut signals, &mut app, AppInput::Engine(question()));
        assert_eq!(out, asked);
        assert!(feed(&mut signals, &mut app, tick(26)).is_empty());
        app.approval = None;
        feed(&mut signals, &mut app, tick(26));
        feed(&mut signals, &mut app, tick(seconds_after_answer));
        assert_eq!(feed(&mut signals, &mut app, done()), want);
    }
}

/// A turn the queue goes on with is not the end: no title and no signal between the two.
#[test]
fn a_message_from_the_queue_puts_the_signal_off() {
    let mut app = TuiOptions::from_env(PermissionMode::Ask, true).app();
    let queue = MessageQueue::default();
    app.set_queue(queue.clone());
    queue.push(Queued::Message("дальше".to_owned()));
    let mut signals = Signals::default();
    signals.start(notifier(Notify::Auto), &AtomicU8::new(0));
    signals.focused = Some(false);
    let start = Instant::now();
    let done = Event::TurnCompleted {
        last_message_uuid: None,
        denied_calls: 0,
        executed_calls: 0,
        stopped_by_user: false,
    };
    let ended = Cmd::Osc9("Напарник: ход закончен (demo)".to_owned());
    for (seconds, goes_on) in [(0, true), (30, false)] {
        let tick = |s: u64| AppInput::Tick(start + Duration::from_secs(seconds + s));
        for input in [tick(0), AppInput::Engine(Event::TurnStarted), tick(20)] {
            app.handle(input);
            signals.update(&app);
        }
        app.handle(AppInput::Engine(done.clone()));
        let out = signals.update(&app);
        assert_eq!(out.is_empty(), goes_on, "{out:?}");
        assert_eq!(out.contains(&ended), !goes_on, "{out:?}");
    }
}
