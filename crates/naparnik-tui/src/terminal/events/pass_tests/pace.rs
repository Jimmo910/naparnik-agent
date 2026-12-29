use super::*;
use crate::terminal::line::{Editor, Input};

fn line_input(editor: &mut Editor, mut batch: Pass) -> Option<Input> {
    let mut action = None;
    while let Some(key) = batch.next_input(&mut None).unwrap() {
        assert!(action.is_none());
        action = editor
            .handle(key, batch.context, "> ", &mut Vec::new())
            .unwrap();
    }
    action
}

fn lf() -> TermEvent {
    TermEvent::Key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL))
}

async fn line_pass(at: Instant, text: &str) -> Pass {
    let mut codes = AltCodes::of_this_system();
    let mut events = text.chars().map(|c| match c {
        '\n' => lf(),
        _ => key(KeyCode::Char(c)),
    });
    read_line_pass(
        &mut codes,
        || at,
        async || events.next().map(|event| Record::Event(Ok(event))),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn lf_keeps_the_draft_and_a_separate_lf_confirms_like_enter() {
    let at = Instant::now();
    let later = at + Duration::from_millis(600);
    for text in ["text", "y", "/quit"] {
        let mut field = Editor::default();
        let draft = format!("{text}\n");
        assert!(line_input(&mut field, line_pass(at, &draft).await).is_none());
        assert!(line_input(&mut field, line_pass(later, "\n").await).is_none());
        let confirm = line_pass(later + crate::app::ANSWER_DELAY, "\n").await;
        assert!(matches!(line_input(&mut field, confirm),
            Some(Input::Submit(s)) if s.text == draft && s.pasted));

        let mut time = at;
        for c in text.chars() {
            assert!(line_input(&mut field, line_pass(time, &c.to_string()).await).is_none());
            time += Duration::from_millis(60);
        }
        assert!(
            matches!(line_input(&mut field, line_pass(time, "\n").await),
            Some(Input::Submit(s)) if s.text == text && !s.pasted)
        );
    }
}

#[tokio::test]
async fn a_lone_lf_waits_for_a_continuation_only_in_the_line_dialogue() {
    let at = Instant::now();
    let mut codes = AltCodes::of_this_system();
    let mut events = [lf(), key(KeyCode::Char('x')), lf()].into_iter();
    let mut batch = read_line_pass(
        &mut codes,
        || at,
        async || {
            if events.len() == 2 {
                tokio::task::yield_now().await;
            }
            events.next().map(|event| Record::Event(Ok(event)))
        },
    )
    .await
    .unwrap();
    assert_eq!(batch.context.text_at, Some(at));
    for expected in [KeyCode::Enter, KeyCode::Char('x'), KeyCode::Enter] {
        assert!(matches!(batch.next_input(&mut None).unwrap(),
            Some(AppInput::Key(k, _)) if k.code == expected && k.modifiers.is_empty()));
    }
    let mut tui = app();
    assert!(apply(&mut tui, pass(at, [lf()])).is_empty());
    assert_eq!(tui.input.text(), "\n");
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
fn ordinary_messages_with_a_fast_last_pair_take_one_enter() {
    for pair in [0, 15] {
        for line in ["обычный текст", "abcd"] {
            let mut ui = app();
            let mut editor = Editor::default();
            let mut at = Instant::now();
            for (i, event) in keys(line).enumerate() {
                let last = i + 1 == line.chars().count();
                at += Duration::from_millis(if last { pair } else { 80 });
                assert!(apply(&mut ui, pass(at, [event.clone()])).is_empty());
                assert!(line_input(&mut editor, pass(at, [event])).is_none());
            }
            at += Duration::from_millis(80);
            let fx = apply(&mut ui, pass(at, keys("\n")));
            assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: line.into() })));
            assert!(matches!(line_input(&mut editor, pass(at, keys("\n"))),
                Some(Input::Submit(s)) if s.text == line));
        }
    }
}

#[test]
fn the_last_pair_is_cleared_by_deletion_or_a_marked_paste() {
    for (edit, expected) in [
        (key(KeyCode::Backspace), "а"),
        (TermEvent::Paste("в".into()), "абв"),
    ] {
        let mut ui = app();
        let mut editor = Editor::default();
        let at = Instant::now();
        let gap = Duration::from_millis(80);
        assert!(apply(&mut ui, pass(at, keys("аб"))).is_empty());
        assert!(line_input(&mut editor, pass(at, keys("аб"))).is_none());
        assert!(apply(&mut ui, pass(at + gap, [edit.clone()])).is_empty());
        assert!(line_input(&mut editor, pass(at + gap, [edit])).is_none());
        let enter = || pass(at + gap * 2, keys("\n"));
        assert!(
            apply(&mut ui, enter()).contains(&AppEffect::SendOp(Op::UserInput {
                text: expected.into()
            }))
        );
        assert!(matches!(line_input(&mut editor, enter()),
            Some(Input::Submit(s)) if s.text == expected));
    }
}

#[test]
fn cursor_keys_keep_a_short_pair_and_deletion_keeps_a_long_burst() {
    for (draft, edit) in [("ab", KeyCode::End), ("abcd", KeyCode::Backspace)] {
        let mut ui = app();
        let mut editor = Editor::default();
        let at = Instant::now();
        let gap = Duration::from_millis(80);
        assert!(apply(&mut ui, pass(at, keys(draft))).is_empty());
        assert!(line_input(&mut editor, pass(at, keys(draft))).is_none());
        assert!(apply(&mut ui, pass(at + gap, [key(edit)])).is_empty());
        assert!(line_input(&mut editor, pass(at + gap, [key(edit)])).is_none());
        let enter = || pass(at + gap * 2, keys("\n"));
        assert!(matches!(
            &apply(&mut ui, enter())[..],
            [AppEffect::InsertHistory(_)]
        ));
        assert!(line_input(&mut editor, enter()).is_none());
    }
}

#[test]
fn a_line_break_stays_with_a_burst_across_backspace() {
    let mut ui = app();
    let mut editor = Editor::default();
    let at = Instant::now();
    let gap = Duration::from_millis(20);
    let draft = || pass(at, keys("draft!"));
    assert!(apply(&mut ui, draft()).is_empty());
    assert!(line_input(&mut editor, draft()).is_none());
    let edit = || pass(at + gap, [key(KeyCode::Backspace)]);
    assert!(apply(&mut ui, edit()).is_empty());
    assert!(line_input(&mut editor, edit()).is_none());
    let end = || pass(at + gap * 2, keys("\n"));
    assert!(apply(&mut ui, end()).is_empty());
    assert_eq!(ui.input.text(), "draft\n");
    assert!(line_input(&mut editor, end()).is_none());
    let later = at + crate::app::ANSWER_DELAY;
    assert!(line_input(&mut editor, pass(later, keys("\n"))).is_none());
    let submit = line_input(
        &mut editor,
        pass(later + crate::app::ANSWER_DELAY, keys("\n")),
    );
    assert!(matches!(submit, Some(Input::Submit(s)) if s.text == "draft\n" && s.pasted));
}

#[test]
fn editing_inside_a_draft_after_the_hint_keeps_the_line_intact() {
    let mut ui = app();
    let mut editor = Editor::default();
    let mut at = Instant::now();
    for batch in [
        keys("hello").collect(),
        vec![key(KeyCode::Left)],
        keys("\n").collect(),
        keys("x").collect(),
        keys("\n").collect(),
    ] {
        at += crate::app::ANSWER_DELAY;
        apply(&mut ui, pass(at, batch.clone()));
        assert!(line_input(&mut editor, pass(at, batch)).is_none());
    }
    assert_eq!(ui.input.text(), "hellxo");
    let submit = line_input(&mut editor, pass(at + crate::app::ANSWER_DELAY, keys("\n")));
    assert!(matches!(submit, Some(Input::Submit(s)) if s.text == "hellxo"));
}

#[test]
fn navigation_clears_separators_but_keeps_the_line_for_review() {
    let mut editor = Editor::default();
    let mut at = Instant::now();
    for batch in [
        keys("hello").collect(),
        keys("\n").collect(),
        vec![key(KeyCode::End)],
        keys("x").collect(),
    ] {
        at += Duration::from_millis(100);
        assert!(line_input(&mut editor, pass(at, batch)).is_none());
    }
    at += crate::app::ANSWER_DELAY;
    assert!(line_input(&mut editor, pass(at, keys("\n"))).is_none());
    let submit = line_input(&mut editor, pass(at + crate::app::ANSWER_DELAY, keys("\n")));
    assert!(matches!(submit, Some(Input::Submit(s)) if s.text == "hellox"));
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
fn short_pieces_keep_the_draft_for_review() {
    for (prefix, piece) in [
        ("", "hi"),
        ("", "abc"),
        ("а", "бв"),
        ("/research argument", "xy"),
        ("!echo argument", "xy"),
        ("!echo argument", "end"),
    ] {
        let mut ui = app();
        let mut editor = Editor::default();
        let gap = Duration::from_millis(100);
        let mut at = Instant::now();
        for c in prefix.chars() {
            at += gap;
            let event = || pass(at, [key(KeyCode::Char(c))]);
            assert!(apply(&mut ui, event()).is_empty());
            assert!(line_input(&mut editor, event()).is_none());
        }
        at += gap;
        assert!(apply(&mut ui, pass(at, keys(piece))).is_empty());
        assert!(line_input(&mut editor, pass(at, keys(piece))).is_none());
        let fx = apply(&mut ui, pass(at + gap, keys("\n")));
        assert!(matches!(&fx[..], [AppEffect::InsertHistory(_)]));
        assert_eq!(ui.input.text(), format!("{prefix}{piece}"));
        assert!(line_input(&mut editor, pass(at + gap, keys("\n"))).is_none());
        assert!(apply(&mut ui, pass(at + gap * 2, keys("x"))).is_empty());
        assert!(line_input(&mut editor, pass(at + gap * 2, keys("x"))).is_none());
        let fx = apply(&mut ui, pass(at + gap * 3, keys("\n")));
        assert!(matches!(&fx[..], [AppEffect::InsertHistory(_)]));
        assert_eq!(ui.input.text(), format!("{prefix}{piece}\nx"));
        assert!(line_input(&mut editor, pass(at + gap * 3, keys("\n"))).is_none());
    }
}

#[test]
fn a_separate_line_break_preserves_both_parts_of_a_draft() {
    for (before, after) in [("first", "second"), ("/new", "line"), ("!echo", "more")] {
        for ms in [50, 70, 120, 600] {
            let mut ui = app();
            let at = Instant::now();
            let gap = Duration::from_millis(ms);
            assert!(apply(&mut ui, pass(at, keys(before))).is_empty());
            apply(&mut ui, pass(at + gap, keys("\n")));
            assert!(apply(&mut ui, pass(at + gap * 2, keys(after))).is_empty());
            assert_eq!(ui.input.expanded_text(), format!("{before}\n{after}"));
            assert!(ui.input.history().is_empty());
        }
    }
}

#[test]
fn an_empty_line_stays_between_two_parts_of_the_same_input() {
    let mut ui = app();
    let mut editor = Editor::default();
    let at = Instant::now();
    let gap = Duration::from_millis(80);
    for (step, part) in ["first", "\n", "\n", "second"].into_iter().enumerate() {
        let time = at + gap * step as u32;
        apply(&mut ui, pass(time, keys(part)));
        assert!(line_input(&mut editor, pass(time, keys(part))).is_none());
    }
    assert_eq!(ui.input.expanded_text(), "first\n\nsecond");
    assert!(ui.input.history().is_empty());
    let later = at + crate::app::ANSWER_DELAY;
    assert!(line_input(&mut editor, pass(later, keys("\n"))).is_none());
    let submit = line_input(
        &mut editor,
        pass(later + crate::app::ANSWER_DELAY, keys("\n")),
    );
    assert!(matches!(submit, Some(Input::Submit(s)) if s.text == "first\n\nsecond"));
}

#[test]
fn a_marked_paste_starts_fresh_after_deleting_the_whole_draft() {
    let mut ui = app();
    let at = Instant::now();
    let gap = Duration::from_millis(100);
    assert!(apply(&mut ui, pass(at, keys("draft"))).is_empty());
    let clear = TermEvent::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(apply(&mut ui, pass(at + gap, [clear])).is_empty());
    assert!(ui.input.is_empty());
    let paste = TermEvent::Paste("new text".into());
    assert!(apply(&mut ui, pass(at + gap * 2, [paste])).is_empty());
    let effects = apply(&mut ui, pass(at + gap * 3, keys("\n")));
    assert!(effects.contains(&AppEffect::SendOp(Op::UserInput {
        text: "new text".into()
    })));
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
        assert!(line_input(&mut editor, pass(later, keys("\n"))).is_none());
        let confirm = pass(later + crate::app::ANSWER_DELAY, keys("\n"));
        assert!(matches!(line_input(&mut editor, confirm),
            Some(Input::Submit(value)) if value.pasted && value.text == line));
    }
    let mut editor = Editor::default();
    assert!(line_input(&mut editor, pass(at, keys("hello"))).is_none());
    let mut output = Vec::new();
    let mut batch = pass(later, keys("\n"));
    let input = batch.next_input(&mut None).unwrap().unwrap();
    assert!(
        editor
            .handle(input, batch.context, "Answer? ", &mut output)
            .unwrap()
            .is_none()
    );
    assert!(
        String::from_utf8(output)
            .unwrap()
            .ends_with("Answer? hello")
    );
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
