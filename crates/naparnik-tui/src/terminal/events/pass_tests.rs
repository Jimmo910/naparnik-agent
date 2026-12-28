use crossterm::event::{KeyCode, KeyModifiers};
use futures_util::FutureExt as _;
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::Op;

use super::*;
use crate::app::{App, AppEffect, AppOptions, BURST_GAP};
use crate::terminal::InputWork;

mod pace;
mod paste;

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
            Some(event) => Some(Record::Event(Ok(event))),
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
        effects.extend(app.handle_in_pass(input, pass.context));
    }
    effects
}

#[cfg(windows)]
#[test]
fn shift_records_do_not_split_the_console_queue() {
    use crate::terminal::console_events::poll_record;

    // Model a console poll consuming one down/up record, even for VK_SHIFT.
    for (draft, text) in [("draft", "\nТекст (A)\n"), ("", "Да!\n")] {
        let mut queue = VecDeque::new();
        for c in text.chars() {
            let shifted = c.is_uppercase() || matches!(c, '(' | ')' | '!');
            if shifted {
                queue.push_back((None, true));
            }
            queue.extend([(Some(c), true), (Some(c), false)]);
            if shifted {
                queue.push_back((None, false));
            }
        }
        let mut codes = AltCodes::of_this_system();
        let pass = read_pass(&mut codes, now, async || {
            let (character, down) = queue.pop_front()?;
            poll_record(
                Ok(character.is_some()),
                || !queue.is_empty(),
                || {
                    let c = character.unwrap();
                    let code = if c == '\n' {
                        KeyCode::Enter
                    } else {
                        KeyCode::Char(c)
                    };
                    let kind = if down {
                        KeyEventKind::Press
                    } else {
                        KeyEventKind::Release
                    };
                    Ok(TermEvent::Key(KeyEvent::new_with_kind(
                        code,
                        KeyModifiers::NONE,
                        kind,
                    )))
                },
            )
        })
        .now_or_never()
        .unwrap()
        .unwrap();
        assert!(queue.is_empty());
        let mut app = app();
        app.input.set_text(draft);
        assert!(apply(&mut app, pass).is_empty());
        assert_eq!(app.input.text(), format!("{draft}{text}"));
    }
}

#[cfg(windows)]
#[test]
fn a_console_that_keeps_reporting_records_still_yields() {
    use crate::terminal::console_events::poll_record;

    let mut codes = AltCodes::of_this_system();
    let mut attempts = 0;
    let pass = read_pass(&mut codes, now, async || {
        attempts += 1;
        assert!(attempts <= PASS_LIMIT);
        poll_record(Ok(false), || true, || panic!("no event to read"))
    })
    .now_or_never()
    .unwrap()
    .unwrap();
    assert_eq!(attempts, PASS_LIMIT);
    assert!(pass.inputs.is_empty());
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
    let mut pass = read_pass(&mut codes, now, async || stream.next().map(Record::Event))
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
fn line_dialog_keeps_a_paste_together_until_a_separate_enter() {
    use crate::terminal::line::{Editor, Input};

    let at = Instant::now();
    for line in ["/exit", "!x", "/mode plan", "message", "four"] {
        for ms in [0, 10, 60, 500, 600] {
            for breaks in ["\n", "\n\n"] {
                let mut field = Editor::default();
                let end = at + Duration::from_millis(ms);
                let mut output = Vec::new();
                let mut read = |mut batch: Pass| {
                    let mut actions = Vec::new();
                    while let Some(key) = batch.next_input(&mut None).unwrap() {
                        if let Some(action) =
                            field.handle(key, batch.context, "> ", &mut output).unwrap()
                        {
                            actions.push(action);
                        }
                    }
                    actions
                };
                if ms == 0 {
                    assert!(read(pass(at, keys(&format!("{line}{breaks}")))).is_empty());
                } else {
                    assert!(read(pass(at, keys(line))).is_empty());
                    assert!(read(pass(end, keys(breaks))).is_empty());
                }
                let mut submitted = read(pass(end + crate::app::ANSWER_DELAY, keys("\n")));
                if submitted.is_empty() {
                    submitted = read(pass(end + crate::app::ANSWER_DELAY * 2, keys("\n")));
                }
                assert!(
                    matches!(
                        &submitted[..],
                        [Input::Submit(value)] if value.pasted && value.text.trim_end() == line
                    ),
                    "{line}, {ms} ms"
                );
            }
        }
    }
}

#[test]
fn line_dialog_distinguishes_fast_typing_and_a_marked_paste() {
    use crate::terminal::line::{Editor, Input};

    let mut at = Instant::now();
    for line in ["/quit", "!x", "y"] {
        let mut field = Editor::default();
        let mut press = |event, time| {
            let mut batch = pass(time, [event]);
            let input = batch.next_input(&mut None).unwrap().unwrap();
            field
                .handle(input, batch.context, "> ", &mut Vec::new())
                .unwrap()
        };
        let gap = Duration::from_millis(60);
        for event in keys(line) {
            at += gap;
            assert!(press(event, at).is_none());
        }
        at += gap;
        assert!(matches!(press(key(KeyCode::Enter), at),
            Some(Input::Submit(value)) if !value.pasted && value.text == line));
        at += gap;
        assert!(press(TermEvent::Paste(format!("{line}\r\n")), at).is_none());
        at += gap;
        assert!(matches!(press(key(KeyCode::Enter), at),
            Some(Input::Submit(value)) if value.pasted && value.text.trim_end() == line));
    }
}

#[test]
fn a_stall_inside_a_command_does_not_erase_the_first_fast_pair() {
    let at = Instant::now();
    let delay = crate::app::ANSWER_DELAY;
    for ms in [10, 60, 500, 600] {
        let mut app = app();
        let rest = at + Duration::from_millis(ms);
        let end = rest + Duration::from_millis(60);
        for (time, piece) in [(at, "/ex"), (rest, "i"), (end, "t")] {
            app.handle(AppInput::Tick(time));
            assert!(apply(&mut app, pass(time, keys(piece))).is_empty());
        }
        let hint = apply(&mut app, pass(end + delay, keys("\n")));
        assert!(format!("{hint:?}").contains("Enter"));
        assert_eq!(app.input.text(), "/exit");
        assert!(apply(&mut app, pass(end + delay * 2, keys("\n"))).contains(&AppEffect::Quit));
    }
}

#[test]
fn the_line_dialog_counts_from_the_first_hint_and_clears_on_interrupt() {
    use crate::terminal::line::{Editor, Input};

    let mut time = Instant::now();
    let mut field = Editor::default();
    let mut read = |event, gap| {
        time += Duration::from_millis(gap);
        let mut batch = pass(time, [event]);
        let input = batch.next_input(&mut None).unwrap().unwrap();
        field
            .handle(input, batch.context, "> ", &mut Vec::new())
            .unwrap()
    };
    for event in keys("!x") {
        assert!(read(event, 10).is_none());
    }
    for ms in [600, 10, 60, 389] {
        assert!(read(key(KeyCode::Enter), ms).is_none());
    }
    assert!(matches!(read(key(KeyCode::Enter), 41),
        Some(Input::Submit(value)) if value.text == "!x" && value.pasted));
    assert!(read(TermEvent::Paste("/exit".into()), 600).is_none());
    let cancel = TermEvent::Key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert!(matches!(read(cancel, 60), Some(Input::Interrupt)));
    assert!(matches!(read(key(KeyCode::Enter), 60),
        Some(Input::Submit(value)) if value.text.is_empty() && !value.pasted));
}

#[test]
fn a_stall_cannot_submit_a_command_or_choose_its_completion() {
    let at = Instant::now();
    for line in ["/exit", "/ex", "!x", "!echo x", " /exit", "/mode plan"] {
        for ms in [0, 10, 60, 500, 600] {
            for breaks in ["\n", "\n\n"] {
                let mut app = app();
                let end = at + Duration::from_millis(ms);
                assert!(apply(&mut app, pass(at, keys(line))).is_empty());
                app.handle(AppInput::Tick(end));
                let fx = apply(&mut app, pass(end, keys(breaks)));
                assert!(app.input.text().starts_with(line), "{line} {ms}: {fx:?}");
                assert!(app.input.history().is_empty());
                assert!(!fx.iter().any(|e| matches!(
                    e,
                    AppEffect::SendOp(_) | AppEffect::Quit | AppEffect::Host(_)
                )));
            }
        }
    }
}

#[test]
fn an_enter_in_the_same_read_as_text_never_arms_the_next_one() {
    let at = Instant::now();
    for line in ["/exit", "!x", "/"] {
        for ms in [10, 60, 500, 600] {
            let mut app = app();
            assert!(apply(&mut app, pass(at, keys(&format!("{line}\n")))).is_empty());
            let next = at + Duration::from_millis(ms);
            let fx = apply(&mut app, pass(next, keys("\n")));
            assert!(app.input.text().starts_with(line), "{line}: {fx:?}");
            assert!(app.input.history().is_empty());
        }
    }
}

#[test]
fn a_split_command_waits_from_the_first_hint() {
    let at = Instant::now();
    let delay = crate::app::ANSWER_DELAY;
    for (line, effect) in [
        ("/exit", AppEffect::Quit),
        (
            "!x",
            AppEffect::SendOp(Op::UserCommand {
                command: "x".into(),
            }),
        ),
    ] {
        for char_ms in [0, 10, 25, 60] {
            let mut app = app();
            let mut time = at;
            for c in line.chars() {
                time += Duration::from_millis(char_ms);
                app.handle(AppInput::Tick(time));
                assert!(apply(&mut app, pass(time, keys(&c.to_string()))).is_empty());
            }
            time += Duration::from_millis(60);
            let fx = apply(&mut app, pass(time, keys("\n")));
            if char_ms == 60 {
                assert!(fx.contains(&effect), "{line}: {fx:?}");
                continue;
            }
            assert!(format!("{fx:?}").contains("Enter"));
            InputWork::default().finish_frame(&mut app, Some(time), time, time);
            for gap in [1, 10, 60, 450, 499] {
                let early = time + Duration::from_millis(gap);
                let fx = apply(&mut app, pass(early, keys("\n")));
                InputWork::default().finish_frame(&mut app, Some(early), early, early);
                assert_eq!(app.input.text(), line, "{gap}: {fx:?}");
            }
            let fx = apply(&mut app, pass(time + delay, keys("\n")));
            assert!(fx.contains(&effect), "{line}: {fx:?}");
        }
    }
}

#[test]
fn confirmation_waits_for_the_hint_to_be_drawn() {
    let at = Instant::now();
    let mut app = app();
    let enter = at + Duration::from_millis(60);
    let draw = enter + Duration::from_millis(90);
    assert!(apply(&mut app, pass(at, keys("/exit"))).is_empty());
    assert!(format!("{:?}", apply(&mut app, pass(enter, keys("\n")))).contains("Enter"));
    let prepared = enter + Duration::from_millis(30);
    InputWork::default().finish_frame(&mut app, Some(prepared), enter, draw);
    let early = draw + crate::app::ANSWER_DELAY - Duration::from_millis(1);
    assert!(!apply(&mut app, pass(early, keys("\n"))).contains(&AppEffect::Quit));
    assert!(
        apply(&mut app, pass(early + crate::app::ANSWER_DELAY, keys("\n")))
            .contains(&AppEffect::Quit)
    );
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

#[tokio::test]
async fn enter_after_an_edit_submits_once_when_no_text_follows() {
    let at = Instant::now();
    for (draft, edit, expected) in [
        ("", key(KeyCode::Up), "again"),
        ("text!", key(KeyCode::Backspace), "text"),
    ] {
        let mut app = app();
        app.input.set_history(vec!["again".into()]);
        app.input.set_text(draft);
        let mut codes = AltCodes::of_this_system();
        let mut pair = pass(at, [edit, key(KeyCode::Enter), enter_release()]);
        let mut release = Some(enter_release());
        let may_submit = pair.may_submit(&app);
        pair.prepare(&mut codes, may_submit, async || {
            release.take().map(|e| Record::Event(Ok(e)))
        })
        .await;
        assert!(release.is_none());
        let fx = apply(&mut app, pair);
        let sends: Vec<_> = fx
            .iter()
            .filter_map(|effect| match effect {
                AppEffect::SendOp(Op::UserInput { text }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(sends, [expected]);
        assert!(app.input.is_empty());
    }
}

#[tokio::test]
async fn a_continuation_after_an_edit_keeps_the_leading_newline() {
    let at = Instant::now();
    for edit in [key(KeyCode::Up), key(KeyCode::Backspace)] {
        let mut app = app();
        app.input.set_text("draft");
        let mut codes = AltCodes::of_this_system();
        let mut pair = pass(at, [edit, key(KeyCode::Enter)]);
        let mut rest = keys("more\n");
        pair.prepare(&mut codes, true, async || {
            rest.next().map(|e| Record::Event(Ok(e)))
        })
        .await;
        assert!(apply(&mut app, pair).is_empty());
        assert!(app.input.text().contains("\nmore\n"));
    }
}

#[tokio::test]
async fn a_pasted_tab_and_newline_stay_even_with_a_completion() {
    let mut app = app();
    app.input.set_files(vec!["example.txt".into()]);
    app.input.set_text("@exa");
    let mut codes = AltCodes::of_this_system();
    let mut pair = pass(Instant::now(), keys("\t\n"));
    pair.prepare(&mut codes, true, async || panic!("unexpected wait"))
        .await;
    assert!(apply(&mut app, pair).is_empty());
    assert_eq!(app.input.text(), "@exa    \n");
}

#[tokio::test]
async fn an_edit_inside_a_fast_paste_keeps_the_final_newline() {
    let at = Instant::now();
    for (text, delay, expected) in [
        ("ab", BURST_GAP / 2, "a\n"),
        ("first\ntext!", Duration::from_millis(20), "first\ntext\n"),
    ] {
        let mut app = app();
        assert!(apply(&mut app, pass(at, keys(text))).is_empty());
        let mut pair = pass(at + delay, [key(KeyCode::Backspace), key(KeyCode::Enter)]);
        let mut codes = AltCodes::of_this_system();
        let may_submit = pair.may_submit(&app);
        pair.prepare(&mut codes, may_submit, async || None).await;
        assert!(apply(&mut app, pair).is_empty());
        assert_eq!(app.input.text(), expected);
    }
}

#[tokio::test]
async fn a_full_pass_and_an_enter_before_a_marked_paste_stay_in_the_field() {
    let at = Instant::now();
    let enter = key(KeyCode::Enter);
    let mut app = app();
    app.input.set_history(vec!["again".into()]);
    let recall = [key(KeyCode::Up), enter.clone()]
        .into_iter()
        .chain(std::iter::repeat_n(enter_release(), PASS_LIMIT - 2));
    let mut full = pass(at, recall);
    let mut codes = AltCodes::of_this_system();
    full.prepare(&mut codes, true, async || panic!("unexpected wait"))
        .await;
    assert!(apply(&mut app, full).is_empty());
    assert_eq!(app.input.text(), "again\n");
    let marked = TermEvent::Paste("one\r\ntwo\n".into());
    let later = at + Duration::from_secs(1);
    assert!(apply(&mut app, pass(later, [enter, marked])).is_empty());
    assert_eq!(app.input.text(), "again\n\none\ntwo\n");
}

#[tokio::test]
async fn a_marked_paste_and_enter_in_one_pass_stay_in_the_field() {
    for (text, expected) in [
        ("!echo x", "!echo x\n"),
        ("/exit", "/exit\n"),
        ("one\r\ntwo\n", "one\ntwo\n\n"),
    ] {
        let mut app = app();
        let mut codes = AltCodes::of_this_system();
        // Events from crossterm for the text followed by an end marker and a carriage return.
        let marked = TermEvent::Paste(text.into());
        let mut pair = pass(Instant::now(), [marked, key(KeyCode::Enter)]);
        let may_submit = pair.may_submit(&app);
        pair.prepare(&mut codes, may_submit, async || None).await;
        assert!(apply(&mut app, pair).is_empty());
        assert_eq!(app.input.text(), expected);
    }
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
        InputWork::default().finish_frame(&mut app, Some(at), at, at + work);
        assert!(app.handle(AppInput::Tick(at + work)).is_empty());
        assert!(apply(&mut app, pass(at + work, keys(after))).is_empty());
        assert_eq!(app.input.text(), format!("{before}{after}"));
    }
}

#[test]
fn busy_engine_frames_cannot_hide_a_second_of_typing_pause() {
    let at = Instant::now();
    let step = Duration::from_millis(20);
    for text in ["x", "plain", "plain\n"] {
        let mut app = app();
        assert!(apply(&mut app, pass(at, keys(text))).is_empty());
        let mut work = InputWork::default();
        work.finish_frame(&mut app, Some(at), at, at);
        for frame in 1..=50 {
            let end = at + step * frame;
            work.finish_frame(&mut app, None, end - step, end);
        }
        let mut end = at + step * 50;
        if text != "x" {
            let fx = apply(&mut app, pass(end, keys("\n")));
            assert!(format!("{fx:?}").contains("Enter"));
            end += crate::app::ANSWER_DELAY;
        }
        let fx = apply(&mut app, pass(end, keys("\n")));
        assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: text.into() })));
    }
}

#[test]
fn only_the_first_intervening_frame_counts_and_never_its_wait() {
    let at = Instant::now();
    let step = Duration::from_millis(20);
    for (frames, idle, send) in [(1, 0, false), (2, 6, true), (1, 26, true)] {
        let mut app = app();
        let mut work = InputWork::default();
        assert!(apply(&mut app, pass(at, keys("x"))).is_empty());
        work.finish_frame(&mut app, Some(at), at, at + step);
        let mut time = at + step + Duration::from_millis(idle);
        for _ in 0..frames {
            work.finish_frame(&mut app, None, time, time + step);
            time += step;
        }
        let fx = apply(&mut app, pass(time, keys("\n")));
        assert_eq!(app.input.is_empty(), send, "{fx:?}");
    }
}

#[test]
fn a_stalled_frame_cannot_hide_a_second_enter_after_a_line_break() {
    let at = Instant::now();
    let mut app = app();
    assert!(apply(&mut app, pass(at, keys("plain\n"))).is_empty());
    let later = at + Duration::from_secs(1);
    InputWork::default().finish_frame(&mut app, Some(at), at, later);
    let hint = apply(&mut app, pass(later, keys("\n")));
    assert!(format!("{hint:?}").contains("Enter"));
    let fx = apply(&mut app, pass(later + crate::app::ANSWER_DELAY, keys("\n")));
    assert!(fx.contains(&AppEffect::SendOp(Op::UserInput {
        text: "plain\n".into()
    })));
}

fn enter_release() -> TermEvent {
    TermEvent::Key(KeyEvent::new_with_kind(
        KeyCode::Enter,
        KeyModifiers::NONE,
        KeyEventKind::Release,
    ))
}

#[test]
fn a_release_alone_needs_no_frame_and_keeps_the_focus_change() {
    let mut pass = pass(Instant::now(), [TermEvent::FocusLost, enter_release()]);
    let mut focus = Some(true);
    assert!(pass.next_input(&mut focus).unwrap().is_none());
    assert_eq!(focus, Some(false));
    assert_eq!(pass.records, 2);
}

#[tokio::test]
async fn ordinary_input_and_enter_on_an_empty_field_need_no_wait() {
    let at = Instant::now();
    let mut codes = AltCodes::of_this_system();
    for (text, draft) in [("\n", false), ("x\n", true), ("\n\n", true), ("\t", true)] {
        let mut first = pass(at, keys(text));
        assert_eq!(
            first
                .prepare(&mut codes, draft, async || panic!("unexpected wait"))
                .await,
            Some(at)
        );
    }
    let mut release = pass(at, [enter_release()]);
    assert_eq!(
        release
            .prepare(&mut codes, true, async || panic!("unexpected wait"))
            .await,
        None
    );
}

#[tokio::test]
async fn a_lone_enter_waits_for_the_rest_of_the_paste_even_across_releases() {
    let at = Instant::now();
    for draft in ["draft", "/exit", "!echo x"] {
        let mut app = app();
        app.input.set_text(draft);
        let mut codes = AltCodes::of_this_system();
        let mut first = pass(at, keys("\n").chain([enter_release()]));
        let mut rest = [enter_release()].into_iter().chain(keys("Текст\n"));
        let started = first
            .prepare(&mut codes, true, async || {
                tokio::task::yield_now().await;
                rest.next().map(|e| Record::Event(Ok(e)))
            })
            .await;
        assert!(started.is_some());
        assert!(apply(&mut app, first).is_empty());
        assert!(apply(&mut app, pass(at, rest)).is_empty());
        assert_eq!(app.input.text(), format!("{draft}\nТекст\n"));
    }
}

#[tokio::test]
async fn a_lone_enter_keeps_a_paste_typed_at_25_ms_per_key() {
    let at = Instant::now();
    let gap = Duration::from_millis(25);
    for (text, pause) in [("draft", Duration::from_secs(1)), ("}", gap)] {
        let mut app = app();
        assert!(apply(&mut app, pass(at, keys(text))).is_empty());
        let mut codes = AltCodes::of_this_system();
        let mut first = pass(at + pause, keys("\n"));
        let mut next = Some(key(KeyCode::Char('x')));
        let ready = tokio::time::Instant::now() + gap;
        let started = first
            .prepare(&mut codes, true, async || {
                tokio::time::sleep_until(ready).await;
                next.take().map(|e| Record::Event(Ok(e)))
            })
            .await;
        assert!(started.is_some());
        assert!(apply(&mut app, first).is_empty());
        assert_eq!(app.input.text(), format!("{text}\nx"));
    }
}

#[test]
fn a_second_enter_after_a_pause_sends_the_recalled_or_pasted_line() {
    let at = Instant::now();
    for (text, ms) in [("again", 8), ("plain\n", 50)] {
        let mut app = app();
        let first = if text == "again" {
            app.input.set_history(vec![text.into()]);
            pass(at, [key(KeyCode::Up)])
        } else {
            pass(at, keys(text))
        };
        assert!(apply(&mut app, first).is_empty());
        let mut later = at + Duration::from_millis(ms);
        if text == "plain\n" {
            let hint = apply(&mut app, pass(later, keys("\n")));
            assert!(format!("{hint:?}").contains("Enter"));
            later += crate::app::ANSWER_DELAY;
        }
        let fx = apply(&mut app, pass(later, keys("\n")));
        assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: text.into() })));
    }
}

#[tokio::test]
async fn waiting_for_more_input_neither_sends_a_protected_enter_nor_counts_a_release() {
    let at = Instant::now();
    for (text, ms, send) in [("x", 7, false), ("plain", 49, false), ("draft", 200, true)] {
        let mut app = app();
        if send {
            app.input.set_text(text);
        } else {
            assert!(apply(&mut app, pass(at, keys(text))).is_empty());
        }
        let mut codes = AltCodes::of_this_system();
        let mut first = pass(at + Duration::from_millis(ms), keys("\n"));
        let mut release = Some(enter_release());
        let before = tokio::time::Instant::now();
        let started = first
            .prepare(&mut codes, true, async || match release.take() {
                Some(e) => Some(Record::Event(Ok(e))),
                None => std::future::pending().await,
            })
            .await;
        assert!(started.is_some());
        assert!(release.is_none());
        // Scheduling can delay the timeout, but it must allow a 25 ms gap.
        assert!(before.elapsed() >= Duration::from_millis(25));
        let fx = apply(&mut app, first);
        if send {
            assert!(fx.contains(&AppEffect::SendOp(Op::UserInput { text: text.into() })));
        } else {
            assert!(fx.is_empty());
            assert_eq!(app.input.text(), format!("{text}\n"));
        }
    }
}

#[test]
fn human_typing_in_separate_passes_submits_on_the_first_enter() {
    let mut app = app();
    let mut at = Instant::now();
    for event in keys("hello") {
        at += Duration::from_millis(90);
        assert!(apply(&mut app, pass(at, [event])).is_empty());
        InputWork::default().finish_frame(&mut app, Some(at), at, at + Duration::from_millis(20));
    }
    let fx = apply(
        &mut app,
        pass(at + Duration::from_millis(20 + 26), keys("\n")),
    );
    assert!(fx.contains(&AppEffect::SendOp(Op::UserInput {
        text: "hello".into()
    })));
}

#[test]
fn the_longer_enter_window_does_not_mark_mentions_or_take_tab() {
    let mut at = Instant::now();
    let mut app = app();
    app.input.set_files(vec!["example.txt".into()]);
    for event in keys("@exa\t") {
        at += Duration::from_millis(10);
        assert!(apply(&mut app, pass(at, [event])).is_empty());
    }
    assert_eq!(app.input.text(), "@example.txt ");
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
