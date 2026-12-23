use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use naparnik_core::display::is_unsafe;

use super::*;

fn env(vars: &[(&str, &str)]) -> HashMap<String, String> {
    vars.iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn notifier(notify: Notify, vars: &[(&str, &str)]) -> Notifier {
    Notifier::new(notify, &env(vars), Path::new("work/demo"))
}

fn bytes(cmd: &Cmd) -> String {
    let mut out = String::new();
    cmd.write_ansi(&mut out).unwrap();
    out
}

fn title(state: &str) -> Cmd {
    Cmd::Title(format!("demo - Напарник ({state})"))
}

const ITERM: &[(&str, &str)] = &[("TERM_PROGRAM", "iTerm.app")];
const LONG: Option<Duration> = Some(Duration::from_secs(11));

#[test]
fn the_sequences() {
    for (cmd, want) in [
        (Cmd::SaveTitle, "\x1b[22;2t"),
        (Cmd::Title("a - b".to_owned()), "\x1b]2;a - b\x07"),
        (Cmd::RestoreTitle, "\x1b]2;\x07\x1b[23;2t"),
        (Cmd::ReportFocus(true), "\x1b[?1004h"),
        (Cmd::ReportFocus(false), "\x1b[?1004l"),
        (Cmd::Bell, "\x07"),
        (Cmd::Osc9("x".to_owned()), "\x1b]9;x\x07"),
    ] {
        assert_eq!(bytes(&cmd), want, "{cmd:?}");
    }
}

/// A directory name with escape sequences cannot end the title's sequence or start another one.
#[test]
fn no_control_characters_of_the_directory_name_reach_the_title_or_a_notification() {
    let root = Path::new("work").join("a\x07b\x1b]0;x\u{9c}c\nd\u{202e}e");
    let mut n = Notifier::new(Notify::Auto, &env(ITERM), &root);
    let mut out = n.start();
    out.extend(n.update(true, Some(1), None, Some(false)));
    let shown: Vec<&String> = out
        .iter()
        .filter_map(|cmd| match cmd {
            Cmd::Title(text) | Cmd::Osc9(text) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(shown.len(), 3, "{out:?}");
    for text in shown {
        assert!(!text.chars().any(|c| c.is_control() || is_unsafe(c)));
        assert!(text.contains("ab]0;xcde"), "{text}");
    }
}

#[test]
fn a_long_directory_name_is_cut_and_a_root_has_none() {
    let long = "п".repeat(200);
    let name = project_name(Path::new(&long));
    assert_eq!(name.chars().count(), NAME_CHARS);
    assert!(name.ends_with('…'));
    let mut root = Notifier::new(Notify::Auto, &env(&[]), Path::new("/"));
    assert_eq!(root.start()[1], Cmd::Title("Напарник (готово)".to_owned()));
}

#[test]
fn the_title_follows_the_state_and_is_written_only_when_it_changes() {
    let mut n = notifier(Notify::Off, &[]);
    assert_eq!(n.start(), [Cmd::SaveTitle, title("готово")]);
    assert_eq!(n.update(true, None, None, None), [title("работает")]);
    assert!(n.update(true, None, LONG, None).is_empty());
    assert_eq!(n.update(true, Some(1), None, None), [title("ждёт ответа")]);
    assert_eq!(n.update(true, None, None, None), [title("работает")]);
    assert_eq!(n.update(false, None, None, None), [title("готово")]);
    assert!(n.update(false, None, None, None).is_empty());
}

#[test]
fn a_long_turn_and_a_question_are_signalled_once_and_only_without_the_focus() {
    let osc = |what: &str| Cmd::Osc9(format!("{what} (demo)"));
    let done = "Напарник: ход закончен";
    let ask = "Напарник: нужен ваш ответ";
    for (focused, done_signal, ask_signal) in [
        (Some(false), Some(osc(done)), Some(osc(ask))),
        (None, Some(Cmd::Bell), Some(Cmd::Bell)),
        (Some(true), None, None),
    ] {
        let mut n = notifier(Notify::Auto, ITERM);
        let signals = |out: Vec<Cmd>| {
            out.into_iter()
                .filter(|cmd| !matches!(cmd, Cmd::Title(_)))
                .collect::<Vec<_>>()
        };
        let want = |signal: &Option<Cmd>| Vec::from_iter(signal.clone());
        n.update(true, None, None, focused);
        let asked = n.update(true, Some(1), None, focused);
        assert_eq!(signals(asked), want(&ask_signal), "{focused:?}");
        // The same question again: nothing. The next one: its own signal.
        assert!(n.update(true, Some(1), None, focused).is_empty());
        let next = n.update(true, Some(2), LONG, focused);
        assert_eq!(signals(next), want(&ask_signal), "{focused:?}");
        n.update(true, None, None, focused);
        let ended = n.update(false, None, None, focused);
        assert_eq!(signals(ended), want(&done_signal), "{focused:?}");
        assert!(n.update(false, None, None, focused).is_empty());
    }
}

#[test]
fn a_turn_of_ten_seconds_or_less_ends_quietly() {
    let mut n = notifier(Notify::Bell, &[]);
    n.update(true, None, None, None);
    n.update(true, None, Some(LONG_TURN), None);
    assert_eq!(n.update(false, None, None, None), [title("готово")]);
    // The time of the turn before does not count for the next one.
    n.update(true, None, LONG, None);
    assert!(n.update(false, None, None, None).contains(&Cmd::Bell));
    n.update(true, None, None, None);
    assert!(!n.update(false, None, None, None).contains(&Cmd::Bell));
}

#[test]
fn which_terminal_gets_a_notification() {
    let signal = |vars: &[(&str, &str)]| notifier(Notify::Auto, vars).signal;
    for vars in [
        ITERM,
        &[("LC_TERMINAL", "iTerm2")],
        &[("TERM_PROGRAM", "WezTerm")],
        &[("TERM_PROGRAM", "ghostty")],
        &[("TERM", "xterm-ghostty")],
        &[("TERM", "xterm-kitty")],
        &[("TERM", "foot")],
    ] {
        assert_eq!(signal(vars), Some(Signal::Osc9), "{vars:?}");
    }
    for vars in [
        &[][..],
        &[("WT_SESSION", "1")],
        &[("TERM", "xterm-256color")],
        &[("TERM_PROGRAM", "Apple_Terminal")],
        &[("LC_TERMINAL", "iTerm2"), ("TMUX", "x")],
        &[("TERM", "xterm-kitty"), ("STY", "x")],
        &[("TERM_PROGRAM", "WezTerm"), ("ZELLIJ", "0")],
    ] {
        assert_eq!(signal(vars), Some(Signal::Bell), "{vars:?}");
    }
    assert_eq!(notifier(Notify::Bell, ITERM).signal, Some(Signal::Bell));
    assert_eq!(notifier(Notify::Off, ITERM).signal, None);
}

#[test]
fn a_dumb_terminal_gets_nothing_and_the_linux_console_no_title() {
    let mut dumb = notifier(Notify::Bell, &[("TERM", "dumb")]);
    assert!(dumb.start().is_empty());
    assert!(dumb.update(true, Some(1), LONG, None).is_empty());
    let mut console = notifier(Notify::Auto, &[("TERM", "linux")]);
    assert!(console.start().is_empty());
    assert_eq!(console.update(true, Some(1), None, None), [Cmd::Bell]);
}

fn completed() -> Event {
    Event::TurnCompleted {
        last_message_uuid: None,
        denied_calls: 0,
        executed_calls: 0,
        stopped_by_user: false,
    }
}

/// The line dialogue with a turn of `seconds`, `asked` of them spent answering a question.
fn line_turn(notifier: Option<Notifier>, seconds: u64, asked: u64) -> Vec<Cmd> {
    let written = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&written);
    let mut line = LineSignals::new(
        notifier,
        Box::new(move |cmd: Cmd| sink.lock().unwrap().push(cmd)),
    );
    let start = Instant::now();
    let at = |s: u64| start + Duration::from_secs(s);
    line.event(&Event::TurnStarted, false, start);
    if asked > 0 {
        line.asked(7, at(1));
        line.answered(at(1 + asked));
    }
    line.event(&completed(), false, at(seconds));
    drop(line);
    let written = written.lock().unwrap();
    written.clone()
}

#[test]
fn the_line_dialogue_rings_and_puts_the_title_back() {
    let line = || Some(notifier(Notify::Auto, ITERM));
    assert_eq!(
        line_turn(line(), 30, 0),
        [
            Cmd::SaveTitle,
            title("готово"),
            title("работает"),
            title("готово"),
            Cmd::Bell,
            Cmd::RestoreTitle,
        ]
    );
    // 30 s with 25 of them answering: the question rings, the 5 s of the turn's own do not.
    assert_eq!(
        line_turn(line(), 30, 25),
        [
            Cmd::SaveTitle,
            title("готово"),
            title("работает"),
            title("ждёт ответа"),
            Cmd::Bell,
            title("работает"),
            title("готово"),
            Cmd::RestoreTitle,
        ]
    );
    // Stdout is not a terminal.
    assert!(line_turn(None, 30, 5).is_empty());
}

/// Turns that follow each other by themselves (a goal, the queue) ring once, at the end of the last
/// one, however short it was; the idle prompt after it does not ring again.
#[test]
fn turns_that_go_on_ring_once_at_the_end() {
    let written = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&written);
    let mut line = LineSignals::new(
        Some(notifier(Notify::Auto, ITERM)),
        Box::new(move |cmd: Cmd| sink.lock().unwrap().push(cmd)),
    );
    let start = Instant::now();
    let at = |s: u64| start + Duration::from_secs(s);
    for turn in 0..3 {
        line.event(&Event::TurnStarted, true, at(turn * 30));
        line.event(&completed(), true, at(turn * 30 + 29));
    }
    line.event(&Event::TurnStarted, true, at(90));
    line.event(&completed(), true, at(91));
    assert!(!written.lock().unwrap().contains(&Cmd::Bell));
    line.idle(at(91));
    line.idle(at(200));
    assert_eq!(
        written.lock().unwrap()[1..],
        [
            title("готово"),
            title("работает"),
            title("готово"),
            Cmd::Bell
        ]
    );
}
