use super::*;
use crate::terminal::line::{Editor, Input};

fn line_input(editor: &mut Editor, mut batch: Pass) -> Option<Input> {
    let mut action = None;
    while let Some(key) = batch.next_input(&mut None).unwrap() {
        assert!(action.is_none());
        action = editor.handle(key, batch.context, &mut Vec::new()).unwrap();
    }
    action
}

#[test]
fn one_fast_pair_in_ordinary_typing_needs_one_enter() {
    for line in ["обычный текст", "/exit", "!echo ok"] {
        for (ms, frame) in [(60, 0), (90, 70), (100, 70)] {
            for pair in [0, 15] {
                let mut app = app();
                let mut editor = Editor::default();
                let mut time = Instant::now();
                let mut letters = line.chars();
                let mut work = InputWork::default();
                while let Some(c) = letters.next() {
                    let mut piece = c.to_string();
                    let second = app.input.text().chars().count() == 1;
                    if second && pair == 0 {
                        piece.push(letters.next().unwrap());
                    }
                    time += Duration::from_millis(if second && pair != 0 { pair } else { ms });
                    assert!(apply(&mut app, pass(time, keys(&piece))).is_empty());
                    assert!(line_input(&mut editor, pass(time, keys(&piece))).is_none());
                    let draw = if app.input.text().chars().count() == 1 {
                        0
                    } else {
                        frame
                    };
                    work.finish_frame(
                        &mut app,
                        Some(time),
                        time,
                        time + Duration::from_millis(draw),
                    );
                }
                time += Duration::from_millis(ms);
                let fx = apply(&mut app, pass(time, keys("\n")));
                assert!(
                    fx.iter()
                        .any(|action| matches!(action, AppEffect::Quit | AppEffect::SendOp(_))),
                    "{line}, {pair}, {frame}: {fx:?}"
                );
                assert!(matches!(line_input(&mut editor, pass(time, keys("\n"))),
                    Some(Input::Submit(s)) if s.text == line && !s.pasted));
            }
        }
    }
}

#[test]
fn tab_completes_a_command_and_enter_selects_a_file() {
    let at = Instant::now();
    let later = at + Duration::from_millis(100);
    let mut ui = app();
    assert!(apply(&mut ui, pass(at, keys("/mod"))).is_empty());
    assert!(apply(&mut ui, pass(later, keys("\t"))).is_empty());
    assert_eq!(ui.input.text(), "/mode ");
    let mut ui = app();
    ui.input.set_files(vec!["example.txt".into()]);
    for (i, c) in "@exa".chars().enumerate() {
        let time = at + Duration::from_millis(i as u64 * 15);
        apply(&mut ui, pass(time, keys(&c.to_string())));
    }
    assert!(ui.input.is_popup_open());
    assert!(apply(&mut ui, pass(later, keys("\n"))).is_empty());
    assert_eq!(ui.input.text(), "@example.txt ");
    assert!(ui.input.history().is_empty());
}

#[test]
fn an_immediate_line_break_stays_with_the_marked_text() {
    let mut editor = Editor::default();
    let at = Instant::now();
    assert!(line_input(&mut editor, pass(at, [TermEvent::Paste("/exit".into())])).is_none());
    assert!(line_input(&mut editor, pass(at + BURST_GAP / 2, keys("\n"))).is_none());
}

#[test]
fn a_marked_command_waits_for_one_deliberate_enter() {
    for line in ["/exit", "/research first\nsecond", "!echo test"] {
        let mut ui = app();
        let mut editor = Editor::default();
        let at = Instant::now();
        let paste = || pass(at, [TermEvent::Paste(line.to_owned())]);
        assert!(apply(&mut ui, paste()).is_empty());
        assert!(line_input(&mut editor, paste()).is_none());
        assert_eq!(ui.input.expanded_text(), line);
        let send = || pass(at + Duration::from_millis(60), keys("\n"));
        let fx = apply(&mut ui, send());
        assert!(
            fx.iter()
                .any(|action| matches!(action, AppEffect::Quit | AppEffect::SendOp(_))),
            "{line}: {fx:?}"
        );
        assert!(matches!(line_input(&mut editor, send()),
            Some(Input::Submit(s)) if s.text == line && s.pasted));
    }
}

#[test]
fn a_marked_argument_completes_a_typed_research_request() {
    let mut ui = app();
    let mut at = Instant::now();
    for (index, event) in keys("/research ").enumerate() {
        at += Duration::from_millis(if index == 2 { 15 } else { 60 });
        assert!(apply(&mut ui, pass(at, [event])).is_empty());
    }
    let paste = TermEvent::Paste("first\nsecond".into());
    assert!(apply(&mut ui, pass(at, [paste])).is_empty());
    let fx = apply(&mut ui, pass(at + Duration::from_millis(60), keys("\n")));
    assert!(
        fx.iter().any(|action| matches!(action,
        AppEffect::SendOp(Op::UserInput { text }) if text.contains("first\nsecond"))),
        "{fx:?}"
    );
}

#[test]
fn short_choices_keep_their_origin_and_the_hint_redisplays_the_draft() {
    let at = Instant::now();
    let later = at + Duration::from_millis(60);
    for line in ["12", "yes"] {
        let mut editor = Editor::default();
        assert!(line_input(&mut editor, pass(at, keys(line))).is_none());
        assert!(matches!(line_input(&mut editor, pass(later, keys("\n"))),
            Some(Input::Submit(value)) if value.pasted && value.text == line));
    }
    let mut editor = Editor::default();
    assert!(line_input(&mut editor, pass(at, keys("hello"))).is_none());
    let mut output = Vec::new();
    let mut batch = pass(later, keys("\n"));
    let input = batch.next_input(&mut None).unwrap().unwrap();
    assert!(
        editor
            .handle(input, batch.context, &mut output)
            .unwrap()
            .is_none()
    );
    assert!(String::from_utf8(output).unwrap().ends_with("> hello"));
}

#[test]
fn ctrl_d_ends_only_an_empty_line() {
    let mut editor = Editor::default();
    let at = Instant::now();
    let later = at + Duration::from_millis(100);
    let end = || TermEvent::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(line_input(&mut editor, pass(at, keys("x"))).is_none());
    assert!(line_input(&mut editor, pass(later, [end()])).is_none());
    assert!(matches!(line_input(&mut editor, pass(later, keys("\n"))),
        Some(Input::Submit(line)) if line.text == "x"));
    assert!(matches!(
        line_input(&mut editor, pass(later, [end()])),
        Some(Input::End)
    ));
}
