#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The app state machine (exact effects for a plain answer and a tool round, keys, approval
//! placeholder) and the live viewport rendered on a `TestBackend` (idle screen at 80 and 40
//! columns, reads, an edit with its diff, a command with live output, the plan panel).

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{
    ApprovalKind, CallStatus, Event, PlanItem, PlanStatus, Risk, ToolCallInfo, ToolKind,
};
use naparnik_tui::app::{ANSWER_DELAY, BURST_GAP, COMMAND_TAIL, MAX_DIFF_LINES};
use naparnik_tui::host::{Copied, HostReply, ResumeEntry};
use naparnik_tui::terminal::{await_removals, live_rows, viewport_rows};
use naparnik_tui::{App, AppEffect, AppInput, AppOptions, draw};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::text::Line;
use std::cell::Cell;
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthStr;

fn app(width: u16) -> App {
    App::new(AppOptions {
        width,
        height: 20,
        no_color: false,
        mode: PermissionMode::Ask,
        trusted: true,
    })
}

fn plain(line: &Line<'_>) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// Effects as text: `history a|b`, `op <json>`, `quit`.
fn show(fx: &[AppEffect]) -> Vec<String> {
    assert!(
        fx.iter().all(|e| !matches!(
            e,
            AppEffect::InsertMarkdown(_) | AppEffect::InsertLayoutHistory(_)
        )),
        "adaptive history effect in inline test"
    );
    fx.iter()
        .map(|e| match e {
            AppEffect::SendOp(op) => format!("op {}", serde_json::to_string(op).unwrap()),
            AppEffect::InsertHistory(lines) => format!(
                "history {}",
                lines.iter().map(plain).collect::<Vec<_>>().join("|")
            ),
            AppEffect::InsertMarkdown(_) | AppEffect::InsertLayoutHistory(_) => {
                "adaptive history".to_owned()
            }
            AppEffect::Mouse(on) => format!("mouse {on}"),
            AppEffect::TerminalCopy(text) => format!("terminal copy {text}"),
            AppEffect::Quit => "quit".to_owned(),
            AppEffect::Host(request) => format!("host {request:?}"),
            AppEffect::Resume(entry) => format!("resume {}", entry.session_id),
            AppEffect::Edit(text) => format!("edit {text}"),
            AppEffect::EditFile(path) => format!("edit file {}", path.display()),
        })
        .collect()
}

fn ev(app: &mut App, event: Event) -> Vec<String> {
    show(&app.handle(AppInput::Engine(event)))
}

thread_local! {
    /// The test's clock for key times: a start and how far it has run.
    static CLOCK: Cell<Option<(Instant, Duration)>> = const { Cell::new(None) };
}

fn now() -> Instant {
    CLOCK.with(|c| {
        let (start, run) = c.get().unwrap_or((Instant::now(), Duration::ZERO));
        c.set(Some((start, run)));
        start + run
    })
}

fn advance(by: Duration) {
    now();
    CLOCK.with(|c| {
        if let Some((start, run)) = c.get() {
            c.set(Some((start, run + by)));
        }
    });
}

/// A typing pace: far from a burst.
const TYPING: Duration = Duration::from_millis(40);

/// The frame the event loop draws before the next input: the app's viewport.
fn frame(app: &App) {
    let rows = viewport_rows(app.height());
    let mut terminal = Terminal::new(TestBackend::new(app.width(), rows)).unwrap();
    terminal.draw(|f| draw(app, f)).unwrap();
}

/// A key at the typing pace, after the frame the loop would have drawn.
fn press(app: &mut App, key: KeyEvent) -> Vec<AppEffect> {
    frame(app);
    advance(TYPING);
    app.handle(AppInput::Key(key, now()))
}

fn key(app: &mut App, code: KeyCode) -> Vec<String> {
    show(&press(app, KeyEvent::new(code, KeyModifiers::NONE)))
}

fn ctrl(app: &mut App, c: char) -> Vec<String> {
    show(&press(
        app,
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL),
    ))
}

/// A tick now (by the test clock).
fn tick_now(app: &mut App) -> Vec<AppEffect> {
    app.handle(AppInput::Tick(now()))
}

/// The dialog is drawn, a tick sees it, the answer delay passes.
fn settle(app: &mut App) {
    frame(app);
    advance(Duration::from_millis(1));
    assert!(tick_now(app).is_empty());
    advance(ANSWER_DELAY);
}

/// A key that answers the dialog and the tick that sends the answer.
fn answer(app: &mut App, code: KeyCode) -> Vec<String> {
    if code == KeyCode::Enter && app.approval.as_ref().is_some_and(|p| p.comment.is_some()) {
        advance(ANSWER_DELAY);
    }
    let mut fx = press(app, KeyEvent::new(code, KeyModifiers::NONE));
    advance(if matches!(code, KeyCode::Char(_)) {
        Duration::from_millis(200)
    } else {
        TYPING
    });
    fx.extend(tick_now(app));
    show(&fx)
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        assert!(key(app, KeyCode::Char(c)).is_empty());
    }
}

/// History lines of all effects, in order.
fn history(fx: &[AppEffect]) -> Vec<String> {
    fx.iter()
        .flat_map(|e| match e {
            AppEffect::InsertHistory(lines) => lines.iter().map(plain).collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn screen(app: &App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| draw(app, f)).unwrap();
    let buf = terminal.backend().buffer();
    let mut rows = Vec::new();
    for y in 0..height {
        let mut row = String::new();
        let mut skip = 0;
        for x in 0..width {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let symbol = buf[(x, y)].symbol();
            row.push_str(symbol);
            skip = symbol.width().saturating_sub(1);
        }
        rows.push(row.trim_end().to_owned());
    }
    rows.join("\n")
}

fn started(id: &str, name: &str, summary: &str) -> Event {
    Event::ToolCallStarted {
        call_id: id.into(),
        name: name.into(),
        summary: summary.into(),
        kind: ToolKind::Client,
    }
}

fn finished(id: &str, status: CallStatus, preview: &str) -> Event {
    Event::ToolCallFinished {
        call_id: id.into(),
        status,
        output_preview: preview.into(),
        missing: false,
    }
}

fn message(text: &str, calls: &[(&str, &str)]) -> Event {
    Event::AssistantMessage {
        uuid: "a".into(),
        text: text.into(),
        tool_calls: calls
            .iter()
            .map(|(id, name)| ToolCallInfo {
                id: (*id).into(),
                name: (*name).into(),
                arguments: "{}".into(),
            })
            .collect(),
        perhaps_cut: false,
    }
}

fn completed() -> Event {
    Event::TurnCompleted {
        last_message_uuid: Some("a".into()),
        denied_calls: 0,
        executed_calls: 1,
        stopped_by_user: false,
    }
}

#[test]
fn plain_answer() {
    let mut app = app(80);
    type_text(&mut app, "Привет");
    assert_eq!(
        key(&mut app, KeyCode::Enter),
        [
            "history |› Привет",
            r#"op {"type":"user_input","text":"Привет"}"#
        ]
    );
    assert!(app.input.is_empty());
    assert!(ev(&mut app, Event::user("Привет".into())).is_empty());
    assert!(ev(&mut app, Event::TurnStarted).is_empty());
    assert!(app.is_busy());
    // The first delta opens the answer with a blank line; an unfinished line stays live.
    assert_eq!(
        ev(
            &mut app,
            Event::TextDelta {
                text: "Гото".into()
            }
        ),
        ["history "]
    );
    assert!(
        ev(
            &mut app,
            Event::TextDelta {
                text: "во.".into()
            }
        )
        .is_empty()
    );
    assert_eq!(screen(&app, 80, 6).lines().nth(2), Some("Готово."));
    assert_eq!(ev(&mut app, message("Готово.", &[])), ["history Готово."]);
    assert!(ev(&mut app, completed()).is_empty());
    assert!(!app.is_busy());
}

#[test]
fn tool_round() {
    let mut app = app(80);
    type_text(&mut app, "Прочитай");
    key(&mut app, KeyCode::Enter);
    assert!(ev(&mut app, Event::TurnStarted).is_empty());
    assert!(ev(&mut app, message("", &[("c1", "read_file")])).is_empty());
    assert!(ev(&mut app, started("c1", "read_file", "src/main.rs")).is_empty());
    assert_eq!(
        ev(&mut app, finished("c1", CallStatus::Ok, "1\tfn main() {}")),
        ["history ● read_file src/main.rs ✓"]
    );
    assert_eq!(
        ev(
            &mut app,
            Event::TextDelta {
                text: "Прочитал.".into()
            }
        ),
        ["history "]
    );
    assert_eq!(
        ev(&mut app, message("Прочитал.", &[])),
        ["history Прочитал."]
    );
    assert!(ev(&mut app, completed()).is_empty());
}

/// A missing file: its own word and a dim line, no red and no tick; unlike a failure and a
/// refusal.
#[test]
fn a_missing_file_is_drawn_calmly() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    let mut end = |id: &str, status, missing, preview: &str| {
        ev(&mut app, started(id, "read_file", "a.rs"));
        let fx = app.handle(AppInput::Engine(Event::ToolCallFinished {
            call_id: id.into(),
            status,
            output_preview: preview.into(),
            missing,
        }));
        let AppEffect::InsertHistory(lines) = &fx[0] else {
            panic!("no history: {fx:?}");
        };
        let red = lines
            .iter()
            .flat_map(|l| &l.spans)
            .any(|s| s.style.fg == Some(Color::Red));
        (history(&fx), red)
    };
    let missing = end("c1", CallStatus::Error, true, "файла нет: a.rs");
    assert_eq!(
        missing,
        (
            vec![
                "● read_file a.rs не найдено".to_owned(),
                "  ⎿ файла нет: a.rs".to_owned()
            ],
            false
        )
    );
    let (failed, red) = end("c2", CallStatus::Error, false, "сбой");
    assert_eq!(failed[0], "● read_file a.rs ✗");
    assert!(red);
    let (refused, red) = end("c3", CallStatus::Rejected, false, "нет");
    assert_eq!(refused[0], "● read_file a.rs ✗ отклонено");
    assert!(red);
}

#[test]
fn idle_screen_at_80_and_40_columns() {
    let app80 = app(80);
    let line80 = "─".repeat(80);
    assert_eq!(
        screen(&app80, 80, 5),
        format!("\n\n{line80}\n› Сообщение (/ команды, @ файлы)\nрежим: ask · ✓ доверенный")
    );
    let app40 = app(40);
    let line40 = "─".repeat(40);
    assert_eq!(
        screen(&app40, 40, 5),
        format!("\n\n{line40}\n› Сообщение (/ команды, @ файлы)\nрежим: ask · ✓ доверенный")
    );
}

/// Parallel reads: one spinner line each while they run; finished ones in a row become one
/// history line.
#[test]
fn reads_run_with_spinners_and_are_grouped() {
    let mut app = app(60);
    ev(&mut app, Event::TurnStarted);
    for (id, path) in [("r1", "a.rs"), ("r2", "b.rs"), ("r3", "c.rs")] {
        ev(&mut app, started(id, "read_file", path));
    }
    assert_eq!(
        screen(&app, 60, 6),
        format!(
            "⠋ read_file a.rs\n⠋ read_file b.rs\n⠋ read_file c.rs\n{}\n› Сообщение (/ команды, @ файлы)\n⠋ думает… · Esc - прервать · режим: ask · ✓ доверенный",
            "─".repeat(60)
        )
    );
    app.handle(AppInput::Tick(std::time::Instant::now()));
    assert!(screen(&app, 60, 6).starts_with("⠙ read_file a.rs"));
    // The second ends first: it waits for the first one (history keeps call order).
    assert!(ev(&mut app, finished("r2", CallStatus::Ok, "x")).is_empty());
    assert!(screen(&app, 60, 6).contains("● read_file b.rs ✓"));
    assert!(!ev(&mut app, finished("r1", CallStatus::Ok, "x")).is_empty());
    let fx = app.handle(AppInput::Engine(finished(
        "r3",
        CallStatus::Error,
        "нет такого файла",
    )));
    assert_eq!(history(&fx), ["● read_file c.rs ✗", "  ⎿ нет такого файла"]);
}

#[test]
fn grouped_history_line() {
    let mut app = app(60);
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("r1", "read_file", "a.rs"));
    ev(&mut app, started("r2", "read_file", "b.rs"));
    ev(&mut app, finished("r2", CallStatus::Ok, "x"));
    assert_eq!(
        ev(&mut app, finished("r1", CallStatus::Ok, "x")),
        ["history ● read_file ×2: a.rs, b.rs ✓"]
    );
}

/// A call line too long for the window is cut before its result mark, which stays: in the
/// history of the inline screen, and on the full screen at a wide and a narrow window.
#[test]
fn a_long_call_line_keeps_its_result_mark() {
    let command = format!("Get-Content '{}'", "x".repeat(200));
    let expected = |width: u16, tail: &str| {
        let kept = usize::from(width) - tail.width() - 1;
        let line = format!("● run_command {command}");
        let head: String = line.chars().take(kept).collect();
        format!("{head}…{tail}")
    };
    for (status, tail) in [
        (CallStatus::Rejected, " ✗ отклонено"),
        (CallStatus::Ok, " ✓"),
    ] {
        for width in [40, 120] {
            let mut inline = app(width);
            ev(&mut inline, Event::TurnStarted);
            ev(&mut inline, started("c1", "run_command", &command));
            let fx = inline.handle(AppInput::Engine(finished("c1", status, "нет")));
            assert_eq!(history(&fx)[0], expected(width, tail));
        }
        // The full screen keeps the whole line and cuts it anew at every width.
        let mut full = app(120);
        full.set_adaptive_screen(true);
        full.handle(AppInput::Engine(Event::TurnStarted));
        full.handle(AppInput::Engine(started("c1", "run_command", &command)));
        full.handle(AppInput::Engine(finished("c1", status, "нет")));
        for width in [120, 40] {
            full.handle(AppInput::Resize(width, 20));
            let shown = screen(&full, width, 20);
            let row = expected(width, tail);
            assert!(shown.lines().any(|line| line == row), "{row}\n{shown}");
        }
    }
}

#[test]
fn an_edit_shows_its_diff_capped_at_40_lines() {
    let mut app = app(60);
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("e1", "edit_file", "src/a.rs"));
    let mut diff = String::from("--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,48 +1,48 @@\n");
    for n in 0..48 {
        diff.push_str(&format!(
            "{}строка {n}\n",
            if n % 2 == 0 { '-' } else { '+' }
        ));
    }
    let fx = app.handle(AppInput::Engine(finished("e1", CallStatus::Ok, &diff)));
    let lines = history(&fx);
    assert_eq!(lines[0], "● edit_file src/a.rs ✓");
    assert_eq!(lines[1], "  ⎿ --- a/src/a.rs");
    assert_eq!(lines[2], "    +++ b/src/a.rs");
    assert_eq!(lines.len(), 1 + MAX_DIFF_LINES + 1);
    assert_eq!(lines[MAX_DIFF_LINES], "    -строка 36");
    assert_eq!(lines[MAX_DIFF_LINES + 1], "    … ещё 11 строк");
    // Colors: added green, removed red, hunk header cyan.
    let AppEffect::InsertHistory(styled) = &fx[0] else {
        panic!("{fx:?}")
    };
    let fg = |n: usize| styled[n].spans.last().unwrap().style.fg;
    assert_eq!(fg(3), Some(Color::Cyan));
    assert_eq!(fg(4), Some(Color::Red));
    assert_eq!(fg(5), Some(Color::Green));
}

#[test]
fn no_color_means_no_colors_in_tool_lines() {
    let mut app = App::new(AppOptions {
        width: 60,
        height: 20,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("e1", "write_file", "a.txt"));
    let fx = app.handle(AppInput::Engine(finished(
        "e1",
        CallStatus::Ok,
        "@@ -0,0 +1 @@\n+a\n-b",
    )));
    let AppEffect::InsertHistory(lines) = &fx[0] else {
        panic!("{fx:?}")
    };
    for span in lines.iter().flat_map(|l| l.spans.iter()) {
        assert_eq!(span.style.fg, None, "{span:?}");
    }
}

/// A command shows its last output lines live; when done, the exit line and the same tail.
#[test]
fn a_command_shows_live_output() {
    let mut app = app(50);
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("x1", "run_command", "cargo test"));
    for n in 1..=7 {
        assert!(
            ev(
                &mut app,
                Event::ToolOutputDelta {
                    call_id: "x1".into(),
                    text: format!("строка {n}\n")
                }
            )
            .is_empty()
        );
    }
    ev(
        &mut app,
        Event::ToolOutputDelta {
            call_id: "x1".into(),
            text: "идёт\x1b[2K".into(),
        },
    );
    let line = "─".repeat(50);
    assert_eq!(
        screen(&app, 50, 9),
        format!(
            "⠋ run_command cargo test\n  ⎿ строка 4\n    строка 5\n    строка 6\n    строка 7\n    идёт\\x1b[2K\n{line}\n› Сообщение (/ команды, @ файлы)\n⠋ думает… · Esc - прервать · режим: ask · ✓ довер…"
        )
    );
    assert_eq!(COMMAND_TAIL, 5);
    let fx = app.handle(AppInput::Engine(finished(
        "x1",
        CallStatus::Ok,
        "exit code: 0\nстрока 1",
    )));
    assert_eq!(
        history(&fx),
        [
            "● run_command cargo test ✓",
            "  ⎿ exit code: 0",
            "    строка 4",
            "    строка 5",
            "    строка 6",
            "    строка 7",
            "    идёт\\x1b[2K",
        ]
    );
}

#[test]
fn the_plan_panel_stays_above_the_input_until_the_turn_ends() {
    let mut app = app(40);
    ev(&mut app, Event::TurnStarted);
    let plan = |a, b| Event::PlanUpdated {
        explanation: Some("чиню".into()),
        items: vec![
            PlanItem {
                step: "найти".into(),
                status: a,
            },
            PlanItem {
                step: "исправить".into(),
                status: b,
            },
        ],
    };
    assert!(ev(&mut app, plan(PlanStatus::InProgress, PlanStatus::Pending)).is_empty());
    // update_plan itself has no tool line: the panel shows it.
    assert!(ev(&mut app, started("p1", "update_plan", "")).is_empty());
    assert!(ev(&mut app, finished("p1", CallStatus::Ok, "ok")).is_empty());
    let line = "─".repeat(40);
    assert_eq!(
        screen(&app, 40, 7),
        format!(
            "План\n  чиню\n  [~] найти\n  [ ] исправить\n{line}\n› Сообщение (/ команды, @ файлы)\n⠋ думает… · Esc - прервать · режим: ask…"
        )
    );
    ev(
        &mut app,
        plan(PlanStatus::Completed, PlanStatus::InProgress),
    );
    assert_eq!(
        ev(&mut app, completed()),
        ["history План|  чиню|  [x] найти|  [~] исправить"]
    );
    assert!(!screen(&app, 40, 7).contains("План"));
}

/// The y/n prompt: it takes the keys; other keys do not
/// answer and do not reach the input.
#[test]
fn approval_prompt_answers_with_y_and_n() {
    let mut app = app(60);
    ev(&mut app, Event::TurnStarted);
    ev(
        &mut app,
        Event::ApprovalRequested {
            request_id: 4,
            call_id: Some("x1".into()),
            kind: ApprovalKind::Tool,
            summary: "rm -rf target".into(),
            risk: Some(Risk::Execute),
            reason: Some("вне проекта".into()),
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        },
    );
    assert!(screen(&app, 60, 6).contains("Разрешить? rm -rf target"));
    settle(&mut app);
    assert!(key(&mut app, KeyCode::Char('x')).is_empty());
    assert!(app.input.is_empty());
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [r#"op {"type":"approval","request_id":4,"decision":{"type":"allow"}}"#]
    );
    assert!(app.approval.is_none());
    ev(
        &mut app,
        Event::ApprovalRequested {
            request_id: 5,
            call_id: None,
            kind: ApprovalKind::ContinueTurn,
            summary: "50".into(),
            risk: None,
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        },
    );
    settle(&mut app);
    assert_eq!(
        answer(&mut app, KeyCode::Esc),
        [r#"op {"type":"approval","request_id":5,"decision":{"type":"deny","comment":null}}"#]
    );
}

/// An agent (`run_agent`): its progress is live under the call; its question shows who asks
/// whatever the kind, is answered as usual, and never offers a rule for `run_agent` itself.
#[test]
fn an_agent_shows_its_progress_and_its_questions_name_it() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("c1", "run_agent", "research: Ключи"));
    let delta = |text: &str| Event::ToolOutputDelta {
        call_id: "c1".into(),
        text: text.into(),
    };
    ev(&mut app, delta("запущен\n"));
    ev(&mut app, delta("read_file /x/a.rs\n"));
    let shown = screen(&app, 80, 9);
    assert!(
        shown.contains("run_agent research: Ключи\n  ⎿ запущен\n    read_file /x/a.rs\n"),
        "{shown}"
    );
    let kinds = [
        (ApprovalKind::Tool, Some(Risk::ReadOnly)),
        (ApprovalKind::Unsandboxed, Some(Risk::Execute)),
        (ApprovalKind::ServerTool, None),
        (ApprovalKind::ContinueTurn, None),
        (ApprovalKind::ServerToolLimit, None),
    ];
    for (request_id, (kind, risk)) in (1..).zip(kinds) {
        ev(
            &mut app,
            Event::ApprovalRequested {
                request_id,
                call_id: Some("c1".into()),
                kind,
                summary: "/x/a.rs".into(),
                risk,
                reason: Some("агент \"Ключи\", read_file: вне проекта".into()),
                preview: None,
                agent: None,
                reads_outside: Vec::new(),
                always: None,
            },
        );
        let shown = screen(&app, 80, 14);
        assert!(
            shown.contains("агент \"Ключи\", read_file: вне проекта"),
            "{kind:?}: {shown}"
        );
        assert!(!shown.contains("run_agent (a)"), "{kind:?}: {shown}");
        settle(&mut app);
        assert_eq!(
            answer(&mut app, KeyCode::Char('y')),
            [format!(
                r#"op {{"type":"approval","request_id":{request_id},"decision":{{"type":"allow"}}}}"#
            )]
        );
    }
    let fx = ev(&mut app, finished("c1", CallStatus::Ok, "готово\nОтвет"));
    assert_eq!(fx, ["history ● run_agent research: Ключи ✓|  ⎿ готово"]);
}

#[test]
fn ctrl_c_interrupts_a_turn_and_quits_when_idle_only_presses_count() {
    let mut app = app(60);
    let release = KeyEvent {
        kind: KeyEventKind::Release,
        ..KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE)
    };
    assert!(app.handle(AppInput::Key(release, now())).is_empty());
    assert!(app.input.is_empty());
    ev(&mut app, Event::TurnStarted);
    assert_eq!(ctrl(&mut app, 'c'), [r#"op {"type":"interrupt"}"#]);
    assert_eq!(ev(&mut app, Event::TurnInterrupted), ["history прервано"]);
    assert!(ctrl(&mut app, 'c').is_empty());
    assert_eq!(ctrl(&mut app, 'c'), ["quit"]);
    assert_eq!(ctrl(&mut app, 'd'), ["quit"]);
}

fn tick(app: &mut App, at: Instant) {
    assert!(app.handle(AppInput::Tick(at)).is_empty());
}

#[test]
fn esc_interrupts_a_turn_only() {
    let mut app = app(60);
    assert!(key(&mut app, KeyCode::Esc).is_empty());
    ev(&mut app, Event::TurnStarted);
    type_text(&mut app, "ещё");
    assert_eq!(key(&mut app, KeyCode::Esc), [r#"op {"type":"interrupt"}"#]);
    assert_eq!(app.input.text(), "ещё");
}

#[test]
fn ctrl_c_clears_the_field_then_quits_on_a_double_press_within_two_seconds() {
    let t0 = Instant::now();
    let mut app = app(80);
    tick(&mut app, t0);
    type_text(&mut app, "черновик");
    // Idle with text: clears, does not arm the quit.
    assert!(ctrl(&mut app, 'c').is_empty());
    assert!(app.input.is_empty());
    assert!(!app.quit_armed());
    // First press on the empty field: a hint in the status line.
    assert!(ctrl(&mut app, 'c').is_empty());
    assert!(screen(&app, 80, 6).contains("Ctrl+C ещё раз - выход"));
    // Too late: the hint is gone and the press is a first one again.
    tick(&mut app, t0 + Duration::from_millis(2500));
    assert!(!app.quit_armed());
    assert!(!screen(&app, 80, 6).contains("Ctrl+C ещё раз"));
    assert!(ctrl(&mut app, 'c').is_empty());
    tick(&mut app, t0 + Duration::from_millis(4000));
    assert_eq!(ctrl(&mut app, 'c'), ["quit"]);
    // Another key between the presses disarms.
    let mut app = app_at(t0);
    assert!(ctrl(&mut app, 'c').is_empty());
    key(&mut app, KeyCode::Left);
    assert!(ctrl(&mut app, 'c').is_empty());
    assert_eq!(ctrl(&mut app, 'c'), ["quit"]);
}

fn app_at(t: Instant) -> App {
    let mut app = app(80);
    tick(&mut app, t);
    app
}

#[test]
fn ctrl_d_quits_on_an_empty_field_only() {
    let mut app = app(60);
    type_text(&mut app, "x");
    assert!(ctrl(&mut app, 'd').is_empty());
    assert_eq!(app.input.text(), "x");
    key(&mut app, KeyCode::Backspace);
    assert_eq!(ctrl(&mut app, 'd'), ["quit"]);
}

#[test]
fn shift_tab_cycles_the_mode_and_shows_it() {
    let mut app = app(80);
    let back_tab = |app: &mut App| {
        show(&press(
            app,
            KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
        ))
    };
    assert_eq!(
        back_tab(&mut app),
        [r#"op {"type":"set_mode","mode":"auto-edit"}"#]
    );
    assert!(screen(&app, 80, 6).contains("режим: auto-edit"));
    assert_eq!(
        back_tab(&mut app),
        [r#"op {"type":"set_mode","mode":"plan"}"#]
    );
    assert_eq!(
        back_tab(&mut app),
        [r#"op {"type":"set_mode","mode":"ask"}"#]
    );
    assert_eq!(app.status.mode, PermissionMode::Ask);
}

#[test]
fn status_line_idle_and_during_a_turn() {
    let t0 = Instant::now();
    let mut app = app_at(t0);
    ev(
        &mut app,
        Event::SessionStarted {
            session_id: "20261218T154328Z-k3v9qa".into(),
            conversation_uuid: None,
            cwd: "/p".into(),
        },
    );
    ev(
        &mut app,
        Event::Status {
            context_percent: Some(12.4),
            sliding_5h_percent: Some(30.0),
            weekly_percent: Some(9.6),
            mode: PermissionMode::AutoEdit,
        },
    );
    let last = |s: String| s.lines().last().unwrap().to_owned();
    assert_eq!(
        last(screen(&app, 100, 4)),
        "режим: auto-edit · контекст 12% · 5 ч 30% · неделя 10% · ✓ доверенный · k3v9qa"
    );
    ev(&mut app, Event::TurnStarted);
    tick(&mut app, t0 + Duration::from_secs(12));
    ev(
        &mut app,
        Event::Usage {
            prompt_tokens: 900,
            cached_tokens: 0,
            completion_tokens: 340,
            context_tokens: 1240,
            max_context: 10000,
        },
    );
    let line = last(screen(&app, 140, 4));
    assert!(
        line.ends_with(
            "думает… 12 с · 340 ток. · Esc - прервать · режим: auto-edit · контекст 12% · 5 ч 30% · неделя 10% · ✓ доверенный · k3v9qa"
        ),
        "{line}"
    );
    tick(&mut app, t0 + Duration::from_secs(125));
    assert!(screen(&app, 140, 4).contains("думает… 2 мин 05 с · 340 ток."));
    // At 40 columns the timer stays, the rest is cut.
    let line = last(screen(&app, 40, 4));
    assert!(line.contains("думает… 2 мин 05 с"), "{line}");
    assert!(line.ends_with('…'), "{line}");
    // A new turn counts its own tokens.
    ev(&mut app, completed());
    ev(&mut app, Event::TurnStarted);
    assert!(!screen(&app, 140, 4).contains("ток."));
}

/// What the last turn took of a limit stands beside it until the next turn starts.
#[test]
fn status_line_says_how_much_a_limit_grew() {
    let mut app = app(100);
    ev(
        &mut app,
        Event::Budget {
            sliding_5h_percent: 30.0,
            weekly_percent: 9.6,
            sliding_5h_growth: Some(0.4),
            weekly_growth: None,
        },
    );
    let idle = screen(&app, 140, 4);
    assert!(idle.contains("5 ч 30% (+0.4) · неделя 10% ·"), "{idle}");
    ev(&mut app, Event::TurnStarted);
    let running = screen(&app, 140, 4);
    assert!(running.contains("5 ч 30% · неделя 10% ·"), "{running}");
}

#[test]
fn the_viewport_is_as_tall_as_the_live_parts_need() {
    let mut app = app(80);
    // Idle: the separator, the input field and the status line, on any terminal height.
    assert_eq!(live_rows(&app, 20), 3);
    assert_eq!(live_rows(&app, 60), 3);
    ev(&mut app, Event::TurnStarted);
    assert_eq!(live_rows(&app, 20), 3);
    ev(&mut app, started("c9", "run_command", "cargo test"));
    let running = live_rows(&app, 20);
    assert!(running > 3, "{running}");
    ev(&mut app, approval_request(4, ApprovalKind::Tool));
    let asking = live_rows(&app, 20);
    assert!(asking > running, "{asking}");
    assert!(asking <= viewport_rows(20), "{asking}");
    // The whole dialog is on a viewport of that height, with no empty row above it.
    let shown = screen(&app, 80, asking);
    assert!(!shown.lines().next().unwrap().trim().is_empty(), "{shown}");
    assert!(shown.contains("Разрешить? cargo test"), "{shown}");
    assert!(shown.contains("Esc - нет"), "{shown}");
    settle(&mut app);
    answer(&mut app, KeyCode::Char('y'));
    assert!(app.approval.is_none());
    assert_eq!(live_rows(&app, 20), running);
    ev(&mut app, finished("c9", CallStatus::Ok, "ok"));
    ev(&mut app, completed());
    // Back to the idle three rows.
    assert_eq!(live_rows(&app, 20), 3);
    // A long message in the input field takes its rows.
    app.handle(AppInput::Paste("один\nдва\nтри".into()));
    assert_eq!(live_rows(&app, 20), 5);
}

#[test]
fn the_status_line_shows_the_end_of_the_session_id() {
    for (id, shown) in [
        // The start of an id is its date: the same for every session of the day.
        ("20261218T154328Z-k3v9qa", "доверенный · k3v9qa"),
        ("20261218T154328Z-7xw2mb", "доверенный · 7xw2mb"),
        ("a1b", "доверенный · a1b"),
    ] {
        let mut app = app(80);
        ev(
            &mut app,
            Event::SessionStarted {
                session_id: id.into(),
                conversation_uuid: None,
                cwd: "/p".into(),
            },
        );
        let screen = screen(&app, 80, 4);
        let line = screen.lines().last().unwrap();
        assert!(line.ends_with(shown), "{line}");
        assert!(!line.contains("20261218"), "{line}");
    }
}

#[test]
fn an_open_dialog_stops_the_model_timer_and_says_it_waits() {
    let secs = Duration::from_secs;
    let last = |s: String| s.lines().last().unwrap().to_owned();
    let mut app = app(140);
    let t0 = now();
    assert!(tick_now(&mut app).is_empty());
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("c9", "run_command", "cargo test"));
    advance(secs(10));
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.turn_elapsed(), Some(secs(10)));
    assert!(last(screen(&app, 140, 12)).contains("думает… 10 с"));

    ev(&mut app, approval_request(5, ApprovalKind::Tool));
    settle(&mut app);
    advance(secs(60));
    assert!(tick_now(&mut app).is_empty());
    // A minute of waiting for the user is not the model's time.
    assert_eq!(app.turn_elapsed(), Some(secs(10)));
    let line = last(screen(&app, 140, 12));
    assert!(line.starts_with("ждёт ответа · режим: ask"), "{line}");
    assert!(!line.contains("думает"), "{line}");

    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(5, r#"{"type":"allow"}"#)]
    );
    assert!(app.approval.is_none());
    assert_eq!(app.turn_elapsed(), Some(secs(10)));
    // The timer runs again from where it stood.
    advance(secs(5));
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.turn_elapsed(), Some(secs(15)));
    let line = last(screen(&app, 140, 12));
    assert!(line.contains("думает… 15 с"), "{line}");
    assert!(now() > t0 + secs(75));
}

#[test]
fn an_untrusted_project_is_marked() {
    let app = App::new(AppOptions {
        width: 60,
        height: 10,
        no_color: false,
        mode: PermissionMode::Plan,
        trusted: false,
    });
    assert!(screen(&app, 60, 4).ends_with("режим: plan · ✗ недоверенный · /trust"));
    assert!(screen(&app, 32, 4).ends_with("режим: plan · ✗ недоверенный"));
    assert!(!screen(&app, 32, 4).contains("/tr"));
}

#[test]
fn a_paste_never_submits_and_enter_during_a_turn_sends_nothing() {
    let mut app = app(60);
    assert!(
        app.handle(AppInput::Paste("строка 1\nстрока 2\n".into()))
            .is_empty()
    );
    assert_eq!(app.input.text(), "строка 1\nстрока 2\n");
    ev(&mut app, Event::TurnStarted);
    assert!(key(&mut app, KeyCode::Enter).is_empty());
    assert!(app.input.is_empty());
    // It waits in the queue: Up brings it back.
    assert!(key(&mut app, KeyCode::Up).is_empty());
    assert_eq!(app.input.text(), "строка 1\nстрока 2\n");
}

#[test]
fn sent_messages_come_back_with_up() {
    let mut app = app(60);
    submit(&mut app, "первый");
    submit(&mut app, "второй");
    assert!(app.input.is_empty());
    assert!(key(&mut app, KeyCode::Up).is_empty());
    assert_eq!(app.input.text(), "второй");
    key(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "первый");
    key(&mut app, KeyCode::Down);
    assert_eq!(app.input.text(), "второй");
}

#[test]
fn slash_commands_are_offered_and_enter_runs_the_chosen_one() {
    let mut app = app(60);
    type_text(&mut app, "/hel");
    assert!(app.input.is_popup_open());
    let shown = screen(&app, 60, 8);
    assert!(shown.contains("/help  команды и клавиши"), "{shown}");
    let fx = key(&mut app, KeyCode::Enter);
    assert_eq!(fx[0], "history |› /help", "{fx:?}");
    assert!(fx[1].starts_with("history "), "{fx:?}");
    assert!(app.input.is_empty());
}

#[test]
fn exit_is_offered_while_it_is_typed_and_leaves() {
    for (typed, name) in [("/ex", "/exit"), ("/qu", "/quit")] {
        let mut app = app(80);
        type_text(&mut app, typed);
        assert!(app.input.is_popup_open(), "{typed}");
        assert!(screen(&app, 80, 12).contains(name), "{typed}");
        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        let mut effects = press(&mut app, enter);
        // The first Enter may only take the suggestion.
        effects.extend(press(&mut app, enter));
        assert!(effects.contains(&AppEffect::Quit), "{typed}: {effects:?}");
    }
}

#[test]
fn esc_closes_the_popup_before_it_interrupts_a_turn() {
    let mut app = app_with_turn();
    type_text(&mut app, "/mo");
    assert!(app.input.is_popup_open());
    assert!(key(&mut app, KeyCode::Esc).is_empty());
    assert!(!app.input.is_popup_open());
    assert_eq!(app.input.text(), "/mo");
    assert_eq!(key(&mut app, KeyCode::Esc), [r#"op {"type":"interrupt"}"#]);
}

#[test]
fn at_completion_offers_project_files_and_not_secrets() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}").unwrap();
    std::fs::write(dir.path().join(".env"), "TOKEN=x").unwrap();
    std::fs::write(dir.path().join("server.key"), "key").unwrap();
    let mut app = app(60);
    let guard = naparnik_core::permissions::PathGuard::new(dir.path(), &[]);
    let index = naparnik_tui::input::scan_files(dir.path(), &guard);
    assert!(reply(&mut app, HostReply::Files(index)).is_empty());
    type_text(&mut app, "смотри @");
    assert!(app.input.is_popup_open());
    let shown = screen(&app, 60, 10);
    assert!(shown.contains("src/main.rs"), "{shown}");
    assert!(!shown.contains(".env"), "{shown}");
    assert!(!shown.contains("server.key"), "{shown}");
    // A query for the secret finds nothing; the project file is inserted with Tab.
    type_text(&mut app, "env");
    assert!(!app.input.is_popup_open());
    for _ in 0..3 {
        key(&mut app, KeyCode::Backspace);
    }
    type_text(&mut app, "mai");
    assert!(key(&mut app, KeyCode::Tab).is_empty());
    assert_eq!(app.input.text(), "смотри @src/main.rs ");
}

fn approval_request(id: u64, kind: ApprovalKind) -> Event {
    Event::ApprovalRequested {
        request_id: id,
        call_id: Some("c9".into()),
        kind,
        summary: "cargo test".into(),
        risk: Some(Risk::Execute),
        reason: Some("команда не в списке разрешённых".into()),
        preview: None,
        agent: None,
        reads_outside: Vec::new(),
        always: (kind == ApprovalKind::Tool).then(|| "run_command(cargo test)".into()),
    }
}

/// A turn with a running `run_command` call asking for approval.
fn asking(id: u64) -> App {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("c9", "run_command", "cargo test"));
    ev(&mut app, approval_request(id, ApprovalKind::Tool));
    app
}

fn approval_op(id: u64, decision: &str) -> String {
    format!(r#"op {{"type":"approval","request_id":{id},"decision":{decision}}}"#)
}

#[test]
fn each_approval_choice_sends_its_exact_op() {
    let allow = r#"{"type":"allow"}"#;
    let always = r#"{"type":"allow_always"}"#;
    let deny = r#"{"type":"deny","comment":null}"#;
    for (keys, decision) in [
        (vec![KeyCode::Char('y')], allow),
        (vec![KeyCode::Char('a')], always),
        (vec![KeyCode::Char('n')], deny),
        (vec![KeyCode::Esc], deny),
        (vec![KeyCode::Down, KeyCode::Enter], allow),
        (vec![KeyCode::Down, KeyCode::Down, KeyCode::Enter], always),
        (vec![KeyCode::Char('j'), KeyCode::Up, KeyCode::Enter], allow),
        (vec![KeyCode::Up, KeyCode::Char('k'), KeyCode::Enter], deny),
        (vec![KeyCode::Char('3')], deny),
        (vec![KeyCode::Tab, KeyCode::Enter], deny),
        (vec![KeyCode::Tab, KeyCode::Char('x'), KeyCode::Esc], deny),
    ] {
        let mut app = asking(7);
        settle(&mut app);
        let (last, before) = keys.split_last().unwrap();
        for k in before {
            assert!(key(&mut app, *k).is_empty(), "{keys:?}");
            assert!(app.approval.is_some());
        }
        if matches!(before.last(), Some(KeyCode::Char('k'))) {
            advance(Duration::from_millis(200));
        }
        assert_eq!(
            answer(&mut app, *last),
            [approval_op(7, decision)],
            "{keys:?}"
        );
        assert!(app.approval.is_none());
    }
}

/// With the Russian layout on the keys y / a / n type н / ф / т: they answer the same; in the
/// comment field (after Tab) and in the input field they are text.
#[test]
fn the_russian_layout_answers_with_the_same_keys_and_types_text_elsewhere() {
    let allow = r#"{"type":"allow"}"#;
    let always = r#"{"type":"allow_always"}"#;
    let deny = r#"{"type":"deny","comment":null}"#;
    for (k, decision) in [
        (KeyCode::Char('н'), allow),
        (KeyCode::Char('ф'), always),
        (KeyCode::Char('т'), deny),
        (KeyCode::Char('Н'), allow),
        (KeyCode::Char('Ф'), always),
        (KeyCode::Char('Т'), deny),
    ] {
        let mut app = asking(7);
        settle(&mut app);
        assert_eq!(answer(&mut app, k), [approval_op(7, decision)], "{k:?}");
        assert!(app.approval.is_none());
        assert!(app.input.is_empty());
    }
    let mut asked = asking(8);
    settle(&mut asked);
    assert!(key(&mut asked, KeyCode::Tab).is_empty());
    type_text(&mut asked, "нфт");
    assert_eq!(
        answer(&mut asked, KeyCode::Enter),
        [approval_op(8, r#"{"type":"deny","comment":"нфт"}"#)]
    );
    // No dialog: the input field types the letters.
    let mut idle = app(80);
    type_text(&mut idle, "нфтНФТ");
    assert_eq!(idle.input.text(), "нфтНФТ");
}

/// Keys in flight when the question opens (typed for the input field, still buffered) are
/// dropped for the answer delay: no answer, nothing in the input field.
#[test]
fn keys_delivered_right_after_the_approval_request_do_not_answer() {
    let mut app = asking(11);
    // Before any frame showed the dialog nothing may answer it.
    advance(ANSWER_DELAY * 2);
    let y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    assert!(app.handle(AppInput::Key(y, now())).is_empty());
    advance(TYPING);
    assert!(tick_now(&mut app).is_empty());
    assert!(app.approval.is_some());
    // Drawn now: the keys right after it do not answer either.
    for code in [
        KeyCode::Char('y'),
        KeyCode::Char('a'),
        KeyCode::Char('1'),
        KeyCode::Esc,
        KeyCode::Down,
        KeyCode::Enter,
    ] {
        assert!(key(&mut app, code).is_empty(), "{code:?}");
        advance(TYPING);
        assert!(tick_now(&mut app).is_empty());
    }
    assert!(app.approval.is_some());
    assert_eq!(app.approval.as_ref().unwrap().selected, None);
    assert!(app.input.is_empty());
    // After the delay the same key answers.
    advance(ANSWER_DELAY);
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(11, r#"{"type":"allow"}"#)]
    );
    assert!(app.input.is_empty());
}

/// The dialog opens with nothing highlighted, so Enter alone never allows.
#[test]
fn enter_on_a_fresh_dialog_sends_no_op() {
    let mut app = asking(12);
    settle(&mut app);
    assert!(!screen(&app, 80, 10).contains("› 1."));
    assert!(answer(&mut app, KeyCode::Enter).is_empty());
    assert!(answer(&mut app, KeyCode::Enter).is_empty());
    assert!(app.approval.is_some());
    assert!(key(&mut app, KeyCode::Down).is_empty());
    assert!(screen(&app, 80, 10).contains("› 1. Да (y)"));
    assert_eq!(
        answer(&mut app, KeyCode::Enter),
        [approval_op(12, r#"{"type":"allow"}"#)]
    );
}

/// Keys `gap` apart at the test clock, each after a frame; the effects of all.
fn burst(app: &mut App, codes: &[KeyCode], gap: Duration) -> Vec<String> {
    let mut fx = Vec::new();
    for code in codes {
        frame(app);
        advance(gap);
        fx.extend(app.handle(AppInput::Key(
            KeyEvent::new(*code, KeyModifiers::NONE),
            now(),
        )));
    }
    show(&fx)
}

/// A terminal without bracketed paste sends each newline as Enter.
fn paste_keys(app: &mut App, text: &str) {
    let keys: Vec<_> = text
        .chars()
        .map(|c| match c {
            '\n' => KeyCode::Enter,
            _ => KeyCode::Char(c),
        })
        .collect();
    assert!(burst(app, &keys, Duration::ZERO).is_empty());
}

/// A single pasted line with a final newline looks just like keys read together after a stall.
#[test]
fn one_unmarked_line_with_a_newline_stays_until_another_enter() {
    let mut app = app(80);
    paste_keys(&mut app, "ab\n");
    assert_eq!(app.input.text(), "ab\n");
    let release =
        KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release);
    assert!(app.handle(AppInput::Key(release, now())).is_empty());
    advance(BURST_GAP);
    assert!(tick_now(&mut app).is_empty());
    advance(Duration::from_secs(1));
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.input.text(), "ab\n");
    let hint = key(&mut app, KeyCode::Enter);
    assert!(hint.join(" ").contains("Enter"));
    advance(Duration::from_millis(500));
    let fx = key(&mut app, KeyCode::Enter);
    assert_eq!(
        fx.last().unwrap(),
        r#"op {"type":"user_input","text":"ab\n"}"#
    );
    assert!(app.input.is_empty());
}

#[test]
fn a_later_key_continues_the_draft_even_without_a_tick() {
    let mut app = app(80);
    let codes = [KeyCode::Char('a'), KeyCode::Enter];
    assert!(burst(&mut app, &codes, BURST_GAP / 4).is_empty());
    let fx = burst(&mut app, &[KeyCode::Char('b')], Duration::from_millis(200));
    assert!(fx.is_empty(), "{fx:?}");
    assert_eq!(app.input.text(), "a\nb");
}

/// At the limit an isolated newline can show a hint, even after a tick folded the paste.
#[test]
fn enter_in_the_next_pass_depends_on_the_run_and_the_gap() {
    for ms in [0, 7, 8, 20, 49, 50, 200] {
        for line in [
            "абв",
            "абвг",
            "plain",
            "one\ntwo\nthree",
            "/exit",
            "!echo x",
        ] {
            let mut app = app(80);
            paste_keys(&mut app, line);
            advance(Duration::from_millis(ms));
            assert!(tick_now(&mut app).is_empty());
            let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
            let fx = app.handle(AppInput::Key(enter, now()));
            let limit = if line == "абв" { 26 } else { 50 };
            if ms < limit {
                assert!(fx.is_empty(), "{line:?}, {ms} ms: {fx:?}");
                advance(Duration::from_secs(1));
                assert!(tick_now(&mut app).is_empty());
                assert_eq!(app.input.text(), format!("{line}\n"));
                continue;
            }
            assert_eq!(app.input.text(), line);
            assert!(format!("{fx:?}").contains("Enter"));
            assert!(app.input.history().is_empty());
        }
    }
}

#[test]
fn a_fast_run_can_span_passes_but_slow_typing_does_not_count() {
    for ms in [7, 8, 10, 25, 26, 40] {
        let mut app = app(80);
        let keys = ['a', 'b', 'c', 'd'].map(KeyCode::Char);
        assert!(burst(&mut app, &keys, Duration::from_millis(ms)).is_empty());
        let fx = burst(&mut app, &[KeyCode::Enter], Duration::from_millis(49));
        if ms <= 25 {
            assert!(fx.is_empty());
            assert_eq!(app.input.text(), "abcd\n");
        } else {
            // Outside the fast run the same Enter is ordinary submission.
            assert_eq!(
                fx.last().unwrap(),
                r#"op {"type":"user_input","text":"abcd"}"#
            );
        }
    }
}

#[test]
fn short_fragments_keep_the_longer_enter_window_until_a_pause() {
    for part in ["\n", "\n}", "ab", "}"] {
        let mut app = app(80);
        paste_keys(&mut app, "Текст");
        for piece in [part, "\n"] {
            advance(Duration::from_millis(20));
            assert!(tick_now(&mut app).is_empty());
            paste_keys(&mut app, piece);
        }
        assert_eq!(app.input.text(), format!("Текст{part}\n"));
        advance(Duration::from_millis(50));
        paste_keys(&mut app, "x");
        let fx = burst(&mut app, &[KeyCode::Enter], BURST_GAP);
        assert!(fx.is_empty());
        assert_eq!(app.input.text(), format!("Текст{part}\nx\n"));
    }
}

#[test]
fn a_terminal_typing_a_command_every_ten_ms_does_not_run_it() {
    for line in ["/exit", "!echo x"] {
        let mut app = app(80);
        for code in line.chars().map(KeyCode::Char).chain([KeyCode::Enter]) {
            advance(Duration::from_millis(10));
            assert!(tick_now(&mut app).is_empty());
            let key = KeyEvent::new(code, KeyModifiers::NONE);
            assert!(app.handle(AppInput::Key(key, now())).is_empty());
        }
        assert_eq!(app.input.text(), format!("{line}\n"));
    }
}

#[test]
fn a_second_newline_after_a_fast_line_keeps_the_blank_line() {
    let mut app = app(80);
    paste_keys(&mut app, "first\n");
    advance(Duration::from_millis(49));
    paste_keys(&mut app, "\n");
    assert_eq!(app.input.text(), "first\n\n");
}

#[test]
fn enter_after_ordinary_typing_sends_on_the_first_press() {
    let mut app = app(80);
    type_text(&mut app, "hello");
    let fx = burst(&mut app, &[KeyCode::Enter], Duration::from_millis(100));
    assert_eq!(
        fx.last().unwrap(),
        r#"op {"type":"user_input","text":"hello"}"#
    );
    assert!(app.input.is_empty());
}

#[test]
fn a_pause_in_the_last_line_keeps_the_whole_paste_even_when_folded() {
    for (first, folded) in [("a\nb", false), ("a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk", true)] {
        let mut app = app(80);
        paste_keys(&mut app, first);
        advance(BURST_GAP);
        assert!(tick_now(&mut app).is_empty());
        assert_eq!(app.input.text() != first, folded);
        assert_eq!(app.input.expanded_text(), first);
        paste_keys(&mut app, "c\n");
        advance(BURST_GAP);
        assert!(tick_now(&mut app).is_empty());
        assert_eq!(app.input.expanded_text(), format!("{first}c\n"));
    }
}

#[test]
fn a_short_pause_after_enter_keeps_both_lines_with_or_without_a_tick() {
    for tick in [false, true] {
        let mut app = app(80);
        paste_keys(&mut app, "a\n");
        advance(Duration::from_millis(10));
        if tick {
            assert!(tick_now(&mut app).is_empty());
        }
        advance(Duration::from_millis(10));
        paste_keys(&mut app, "b\n");
        advance(BURST_GAP);
        assert!(tick_now(&mut app).is_empty());
        assert_eq!(app.input.text(), "a\nb\n");
    }
}

#[test]
fn a_terminal_line_delay_does_not_send_each_line_separately() {
    let mut app = app(80);
    for line in ["one\n", "two\n", "three\n"] {
        paste_keys(&mut app, line);
        advance(Duration::from_millis(20));
    }
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.input.text(), "one\ntwo\nthree\n");
}

#[test]
fn a_second_enter_in_the_burst_keeps_a_blank_line() {
    let mut app = app(80);
    paste_keys(&mut app, "a\n");
    advance(BURST_GAP / 2);
    paste_keys(&mut app, "\n");
    advance(BURST_GAP);
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.input.text(), "a\n\n");
}

#[test]
fn a_fast_enter_never_runs_a_slash_or_shell_command() {
    for line in ["/exit\n", " /exit\n", "!echo x\n"] {
        let mut app = app(80);
        paste_keys(&mut app, line);
        advance(Duration::from_millis(200));
        assert!(tick_now(&mut app).is_empty());
        assert_eq!(app.input.text(), line);
    }
}

#[test]
fn a_fast_enter_does_not_accept_the_highlighted_slash_command() {
    let mut app = app(80);
    paste_keys(&mut app, "/ex");
    assert!(app.input.is_popup_open());
    paste_keys(&mut app, "\n");
    advance(Duration::from_millis(200));
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.input.text(), "/ex\n");
}

#[test]
fn a_paste_after_a_fast_enter_keeps_the_break_and_the_whole_draft() {
    let mut app = app(80);
    let keys = [KeyCode::Char('a'), KeyCode::Enter];
    assert!(burst(&mut app, &keys, Duration::ZERO).is_empty());
    assert!(app.handle(AppInput::Paste("b\n".into())).is_empty());
    advance(BURST_GAP);
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.input.text(), "a\nb\n");
}

#[test]
fn a_pasted_line_break_cannot_answer_a_new_question() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    let keys = [KeyCode::Char('y'), KeyCode::Enter];
    assert!(burst(&mut app, &keys, Duration::ZERO).is_empty());
    ev(&mut app, approval_request(15, ApprovalKind::Tool));
    advance(BURST_GAP);
    assert!(tick_now(&mut app).is_empty());
    assert!(app.approval.is_some());
    assert_eq!(app.input.text(), "y\n");
}

#[test]
fn explicit_line_breaks_and_bracketed_paste_never_submit_on_a_tick() {
    let mut app = app(80);
    for (code, mods) in [
        (KeyCode::Enter, KeyModifiers::SHIFT),
        (KeyCode::Enter, KeyModifiers::ALT),
        (KeyCode::Enter, KeyModifiers::CONTROL),
        (KeyCode::Char('j'), KeyModifiers::CONTROL),
    ] {
        assert!(burst(&mut app, &[KeyCode::Char('x')], Duration::ZERO).is_empty());
        let key = KeyEvent::new(code, mods);
        assert!(app.handle(AppInput::Key(key, now())).is_empty());
        advance(BURST_GAP);
        assert!(tick_now(&mut app).is_empty());
    }
    assert!(app.handle(AppInput::Paste("end\n".into())).is_empty());
    advance(BURST_GAP);
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.input.text(), "x\nx\nx\nx\nend\n");
}

/// A paste typed as keys (Windows): in the dialog a burst with `y` and Enter answers nothing,
/// in the input field its Enter is a line break and nothing is sent.
#[test]
fn a_burst_with_y_and_enter_neither_answers_nor_submits() {
    let fast = BURST_GAP / 4;
    let mut app = asking(13);
    settle(&mut app);
    let mut fx = burst(&mut app, &[KeyCode::Char('y'), KeyCode::Enter], fast);
    advance(Duration::from_millis(100));
    fx.extend(show(&tick_now(&mut app)));
    assert!(fx.is_empty(), "{fx:?}");
    let mut fx = burst(
        &mut app,
        &[KeyCode::Down, KeyCode::Enter, KeyCode::Char('y')],
        fast,
    );
    advance(Duration::from_millis(100));
    fx.extend(show(&tick_now(&mut app)));
    assert!(fx.is_empty(), "{fx:?}");
    assert!(app.approval.is_some());
    // A single stalled continuation is still part of the burst.
    advance(Duration::from_millis(500));
    assert!(answer(&mut app, KeyCode::Char('y')).is_empty());
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(13, r#"{"type":"allow"}"#)]
    );

    // The input field: "ab⏎y⏎" pasted as keys stays in the field, the line breaks included.
    let mut app = self::app(80);
    let codes = [
        KeyCode::Char('a'),
        KeyCode::Char('b'),
        KeyCode::Enter,
        KeyCode::Char('y'),
        KeyCode::Enter,
    ];
    assert!(burst(&mut app, &codes, fast).is_empty());
    advance(BURST_GAP);
    assert!(tick_now(&mut app).is_empty());
    assert_eq!(app.input.text(), "ab\ny\n");
    // Even a short line and Enter can come together.
    let mut app = self::app(80);
    let fx = burst(&mut app, &[KeyCode::Char('a'), KeyCode::Enter], BURST_GAP);
    assert!(fx.is_empty());
    assert_eq!(app.input.text(), "a\n");
}

/// The Enter that was to send a text the question did not take allows nothing, also when a
/// letter of the text (`о` is on the key of `j`) moves the highlight; the usual answers work.
#[test]
fn enter_after_text_that_was_not_taken_answers_nothing() {
    const REFUSED: &str = "текст не принят · y/n — ответ, Tab — пояснение";
    let allow = approval_op(14, r#"{"type":"allow"}"#);
    let codes: Vec<KeyCode> = "обнови проект".chars().map(KeyCode::Char).collect();
    for pasted in [false, true] {
        for (keys, expected) in [
            (&[KeyCode::Char('y')][..], &allow),
            (&[KeyCode::Char('1')], &allow),
            (&[KeyCode::Down, KeyCode::Enter], &allow),
            (
                &[KeyCode::Esc],
                &approval_op(14, r#"{"type":"deny","comment":null}"#),
            ),
        ] {
            let mut app = asking(14);
            settle(&mut app);
            assert!(!screen(&app, 80, 20).contains(REFUSED));
            if pasted {
                let paste = AppInput::Paste("обнови проект\n".into());
                assert!(app.handle(paste).is_empty());
            } else {
                assert!(burst(&mut app, &codes, BURST_GAP / 4).is_empty());
            }
            advance(Duration::from_secs(1));
            assert!(tick_now(&mut app).is_empty());
            let shown = screen(&app, 80, 20);
            assert!(shown.contains(&format!("Esc - нет\n{REFUSED}")), "{shown}");
            assert_eq!(shown.contains("Первое нажатие пропускается"), !pasted);
            assert!(answer(&mut app, KeyCode::Enter).is_empty());
            // The end of a paste that came late.
            assert!(answer(&mut app, KeyCode::Char('о')).is_empty());
            assert!(answer(&mut app, KeyCode::Enter).is_empty());
            assert!(app.approval.is_some());
            let fx: Vec<String> = keys.iter().flat_map(|k| answer(&mut app, *k)).collect();
            let one = std::slice::from_ref(expected);
            assert_eq!(fx, one, "pasted {pasted}, {keys:?}");
            assert!(!screen(&app, 80, 20).contains(REFUSED));
        }
    }
}

/// The line about the refused text never makes a dialog too high to be answered.
#[test]
fn a_low_screen_still_takes_an_answer_after_refused_text() {
    for height in 5..=12 {
        let answered = |paste: bool| {
            let mut app = asking(15);
            app.handle(AppInput::Resize(80, height));
            settle(&mut app);
            if paste {
                app.handle(AppInput::Paste("текст".into()));
            }
            answer(&mut app, KeyCode::Char('y'))
        };
        assert_eq!(answered(true), answered(false), "{height}");
    }
}

#[test]
fn deny_with_a_comment_sends_the_comment() {
    let mut app = asking(8);
    settle(&mut app);
    assert!(key(&mut app, KeyCode::Tab).is_empty());
    assert!(screen(&app, 80, 12).contains("Пояснение:"));
    type_text(&mut app, "не трогай ");
    assert!(
        app.handle(AppInput::Paste("тесты\nсейчас".into()))
            .is_empty()
    );
    key(&mut app, KeyCode::Backspace);
    assert_eq!(
        answer(&mut app, KeyCode::Enter),
        [approval_op(
            8,
            r#"{"type":"deny","comment":"не трогай тесты сейча"}"#
        )]
    );
    assert!(app.input.is_empty());
}

#[test]
fn a_long_comment_can_be_edited_and_sent_in_a_small_window() {
    let mut app = asking(8);
    app.handle(AppInput::Resize(80, 24));
    settle(&mut app);
    assert!(key(&mut app, KeyCode::Tab).is_empty());
    let pasted = format!("{}z", "ю".repeat(1999));
    assert!(app.handle(AppInput::Paste(pasted)).is_empty());
    let shown = screen(&app, 80, 12);
    assert!(shown.contains("…ю") && shown.contains("юz▏"), "{shown}");
    assert!(key(&mut app, KeyCode::Backspace).is_empty());
    let deny = format!(r#"{{"type":"deny","comment":"{}"}}"#, "ю".repeat(1999));
    assert_eq!(answer(&mut app, KeyCode::Enter), [approval_op(8, &deny)]);
}

#[test]
fn a_clipped_comment_can_be_shortened_or_left_but_never_grants_permission() {
    let mut app = asking(8);
    settle(&mut app);
    key(&mut app, KeyCode::Tab);
    app.handle(AppInput::Paste("abc".into()));
    app.handle(AppInput::Resize(80, 5));
    assert!(key(&mut app, KeyCode::Backspace).is_empty());
    let field = |app: &App| app.approval.as_ref().unwrap().comment.clone();
    assert_eq!(field(&app).as_deref(), Some("ab"));
    assert!(answer(&mut app, KeyCode::Esc).is_empty());
    assert_eq!(field(&app), None);
    for code in [KeyCode::Enter, KeyCode::Char('a'), KeyCode::Char('y')] {
        assert!(answer(&mut app, code).is_empty());
    }
    assert!(app.approval.is_some());
}

#[test]
fn typed_ahead_text_stays_in_the_input_and_does_not_answer() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    type_text(&mut app, "yes");
    ev(&mut app, started("c9", "run_command", "cargo test"));
    assert!(ev(&mut app, approval_request(3, ApprovalKind::Tool)).is_empty());
    assert!(app.approval.is_some());
    assert_eq!(app.input.text(), "yes");
    // A paste while the dialog is open is not an answer and does not reach the input.
    assert!(app.handle(AppInput::Paste("y\n".into())).is_empty());
    assert_eq!(app.input.text(), "yes");
    settle(&mut app);
    assert_eq!(
        answer(&mut app, KeyCode::Char('n')),
        [approval_op(3, r#"{"type":"deny","comment":null}"#)]
    );
    assert_eq!(app.input.text(), "yes");
    // The dialog is gone: keys reach the input again.
    key(&mut app, KeyCode::Char('!'));
    assert_eq!(app.input.text(), "yes!");
}

#[test]
fn the_dialog_shows_the_four_choices_with_the_rule() {
    let app = asking(1);
    let expected = "\
Разрешить? cargo test
  команда не в списке разрешённых
  1. Да (y)
  2. Да, всегда для run_command(cargo test) (a)
  3. Нет (n)
  4. Нет, с пояснением (Tab)
↑↓ и Enter или y/a/n/Tab; Esc - нет";
    let shown = screen(&app, 80, 20);
    assert!(shown.contains(expected), "{shown}");
    // Continuing the turn has no "always".
    let mut app = app_with_turn();
    ev(
        &mut app,
        Event::ApprovalRequested {
            request_id: 2,
            call_id: None,
            kind: ApprovalKind::ContinueTurn,
            summary: "50".into(),
            risk: None,
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        },
    );
    let shown = screen(&app, 80, 20);
    assert!(
        shown.contains("Продолжить ход? Сделано раундов: 50"),
        "{shown}"
    );
    assert!(!shown.contains("всегда"), "{shown}");
    settle(&mut app);
    assert!(answer(&mut app, KeyCode::Char('a')).is_empty());
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(2, r#"{"type":"allow"}"#)]
    );
}

/// An edit's question shows the diff the engine previewed: colored, escaped, cut to the room the
/// viewport leaves so the choices stay visible.
#[test]
fn the_dialog_shows_the_preview_of_an_edit() {
    let mut app = app(60);
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("e1", "edit_file", "src/a.rs"));
    let mut diff =
        String::from("--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,2 @@\n-old\x1b[31m\n+new\n");
    ev(
        &mut app,
        Event::ApprovalRequested {
            request_id: 6,
            call_id: Some("e1".into()),
            kind: ApprovalKind::Tool,
            summary: "src/a.rs".into(),
            risk: Some(Risk::Edit),
            reason: None,
            preview: Some(diff.clone()),
            agent: None,
            reads_outside: Vec::new(),
            always: Some("edit_file".into()),
        },
    );
    let shown = screen(&app, 60, 20);
    let expected = "\
Разрешить? src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,2 +1,2 @@
-old\\x1b[31m
+new
  1. Да (y)";
    assert!(shown.contains(expected), "{shown}");
    let mut terminal = Terminal::new(TestBackend::new(60, 20)).unwrap();
    terminal.draw(|f| draw(&app, f)).unwrap();
    let buf = terminal.backend().buffer();
    let row = shown.lines().position(|l| l == "+new").unwrap();
    assert_eq!(buf[(0, u16::try_from(row).unwrap())].fg, Color::Green);

    // The first difference in an excerpt can still be beyond the right edge.
    let common = "界".repeat(100);
    let tail = "x".repeat(100);
    let long = format!("@@ -1 +1 @@\n-{common}old{tail}\n+{common}new{tail}");
    app.approval.as_mut().unwrap().preview = Some(long);
    let narrow = screen(&app, 60, 20);
    assert!(
        narrow.contains("界oldx") && narrow.contains("界newx"),
        "{narrow}"
    );

    // Later changes on the same line, including a control character, must be counted.
    let a = "a".repeat(140);
    let b = "b".repeat(49);
    let wide = format!("@@ -1 +1 @@\n-first{a}x{b}z\n+other{a}\u{200b}{b}!");
    app.approval.as_mut().unwrap().preview = Some(wide);
    let small = screen(&app, 60, 15);
    assert!(small.contains("Строк со скрытыми правками: 1"), "{small}");
    assert!(small.contains("невидимые"), "{small}");

    // A short dialog favours both sides of the actual edit over headers and context.
    let context = " one\n two\n three";
    let long = format!("--- a/f\n+++ b/f\n@@ -1,7 +1,7 @@\n{context}\n-old\n+new\n{context}");
    app.approval.as_mut().unwrap().preview = Some(long);
    let short = screen(&app, 60, 15);
    assert!(short.contains("-old\n+new"), "{short}");

    // A long preview: at most 40 lines, and on a short viewport only what fits.
    for i in 0..60 {
        diff.push_str(&format!("+line {i}\n"));
    }
    app.approval.as_mut().unwrap().preview = Some(diff);
    let tall = screen(&app, 60, 80);
    assert!(
        tall.contains("+line 37\nСтрок со скрытыми правками: 22"),
        "{tall}"
    );
    assert!(!tall.contains("+line 38"), "{tall}");
    let short = screen(&app, 60, 16);
    assert!(short.contains("4. Нет, с пояснением (Tab)"), "{short}");
    assert!(short.contains("› Сообщение"), "{short}");
    assert!(
        short.contains("Строк со скрытыми правками: 56\n  1. Да (y)"),
        "{short}"
    );
    assert_eq!(short.lines().count(), 16);
    // The answer is unchanged by the preview.
    settle(&mut app);
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(6, r#"{"type":"allow"}"#)]
    );
}

fn app_with_turn() -> App {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    app
}

#[test]
fn an_edit_never_loses_the_warning_in_a_tiny_or_narrow_window() {
    use naparnik_tui::app::approval_diff;

    let diff = "@@ -1 +1 @@\n-aXbYc\n+a1b2c";
    for room in [0, 1] {
        let shown = approval_diff(diff, 60, room);
        assert_eq!(shown, ["Строк со скрытыми правками: 1"]);
    }
    let long = format!(
        "@@ -1 +1 @@\n-old{}X\n+new{}Y",
        "a".repeat(80),
        "a".repeat(80)
    );
    let shown = approval_diff(&long, 16, 4);
    assert!(shown.iter().all(|line| line.width() <= 16));
    let text = shown.join("");
    assert!(text.contains("old") && text.contains("new"), "{text}");
    assert!(text.contains("Строк со скрытыми правками: 1"), "{text}");

    // An escaped control character can look exactly like the literal text it replaces.
    let escaped = approval_diff("@@ -1 +1 @@\n-a\\x0d\n+a\r", 60, 6).join("\n");
    assert!(
        escaped.contains("Строк со скрытыми правками: 1"),
        "{escaped}"
    );
    assert!(escaped.contains("невидимые"), "{escaped}");

    let spaces = approval_diff("@@ -1 +1 @@\n-a \n+a\t", 60, 6).join("\n");
    assert!(spaces.contains("-a␣\n+a⇥"), "{spaces}");

    let pad = "c".repeat(50);
    let swapped = format!("@@ -1,2 +1,2 @@\n-aaa{pad}X\n-bbb{pad}Y\n+bbb{pad}X\n+aaa{pad}Y");
    let shown = approval_diff(&swapped, 30, 6).join("\n");
    assert!(shown.contains("Строк со скрытыми правками: 2"), "{shown}");
    for end in ["X", "Y"] {
        assert_eq!(shown.matches(end).count(), 2, "{shown}");
    }
    for space in ['\u{a0}', '\u{202f}', '\u{2007}', '\u{3000}'] {
        let diff = format!("@@ -1 +1 @@\n-a b\n+a{space}b");
        let shown = approval_diff(&diff, 60, 4).join("\n");
        assert!(
            shown.contains(&format!("+a\\x{:02x}b", u32::from(space))),
            "{shown}"
        );
        assert!(!shown.contains("Строк со скрытыми"), "{shown}");
    }
}

#[test]
fn only_a_changed_final_newline_needs_a_warning_when_its_marker_does_not_fit() {
    use naparnik_tui::app::approval_diff;

    let marker = "\\ No newline at end of file";
    let same = format!("@@ -1 +1 @@\n-old\n{marker}\n+new\n{marker}");
    assert_eq!(approval_diff(&same, 60, 2), ["-old", "+new"]);
    let changed = format!("@@ -1 +1 @@\n-old\n{marker}\n+old");
    let short = approval_diff(&changed, 60, 2).join("\n");
    assert!(short.contains("Строк со скрытыми правками: 1"), "{short}");
    let whole = approval_diff(&changed, 60, 3);
    assert_eq!(whole, ["-old", marker, "+old"]);
}

#[test]
fn a_no_break_space_in_dropped_context_leaves_room_for_the_edit() {
    use naparnik_tui::app::approval_diff;

    let input = "@@ -1,2 +1,2 @@\n a\u{a0}b\n-old\n+new";
    assert_eq!(approval_diff(input, 40, 2), ["-old", "+new"]);
    let changed = "@@ -1 +1 @@\n-old\n+new\u{a0}";
    assert!(
        approval_diff(changed, 60, 1)
            .join("\n")
            .contains("невидимые")
    );
}

#[test]
fn a_terminal_shows_the_edit_even_when_an_extra_line_is_inserted_first() {
    use naparnik_tui::app::approval_diff;

    let pad = "a".repeat(140);
    let diff = format!("@@ -1 +1,2 @@\n-{pad}old\n+extra\n+{pad}new");
    let shown = approval_diff(&diff, 36, 3).join("\n");
    assert!(shown.contains("aold") && shown.contains("anew"), "{shown}");
    assert!(
        shown.contains("+extra") && !shown.contains("Строк со скрытыми"),
        "{shown}"
    );
}

#[test]
fn a_short_viewport_shows_the_question_before_the_input() {
    let app = asking(1);
    let shown = screen(&app, 40, 6);
    assert!(shown.starts_with("Разрешить? cargo test"), "{shown}");
    // 8 rows: the whole question and all four choices, the input field gives way.
    let shown = screen(&app, 40, 8);
    assert!(shown.contains("  1. Да (y)"), "{shown}");
    assert!(shown.contains("4. Нет, с пояснением (Tab)"), "{shown}");
    assert!(!shown.contains("› Сообщение"), "{shown}");
}

fn command_request(id: u64, summary: &str) -> Event {
    Event::ApprovalRequested {
        request_id: id,
        call_id: Some("c1".into()),
        kind: ApprovalKind::Tool,
        summary: summary.into(),
        risk: Some(Risk::Execute),
        reason: None,
        preview: None,
        agent: None,
        reads_outside: Vec::new(),
        // As the engine: no rule for a dangerous command.
        always: (!summary.contains("rm -rf")).then(|| "run_command(echo)".into()),
    }
}

/// Each line of a command of several lines is shown, the further ones after a
/// continuation mark, so a line after `#` does not look commented out (and the hidden `rm` is
/// named as the danger).
#[test]
fn a_multi_line_command_shows_each_line_with_a_continuation_mark() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("c1", "run_command", "git status"));
    ev(&mut app, command_request(21, "git status #\nrm -rf x"));
    let shown = screen(&app, 80, 10);
    assert!(
        shown.contains(
            "Разрешить? git status #\n  ↳ rm -rf x\n  Опасная команда: удаление файлов\n  1. Да (y)"
        ),
        "{shown}"
    );
    settle(&mut app);
    assert_eq!(
        answer(&mut app, KeyCode::Char('n')),
        [approval_op(21, r#"{"type":"deny","comment":null}"#)]
    );
}

/// A command taller than the room shows its first lines, "… ещё N строк" and its last
/// lines, with every choice on screen; while a frame cannot show the choices no key answers.
#[test]
fn an_overlong_command_is_cut_in_the_middle_and_needs_its_choices_on_screen() {
    let mut app = App::new(AppOptions {
        width: 80,
        height: 40,
        no_color: false,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    let command: Vec<String> = (1..=30).map(|i| format!("echo {i}")).collect();
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("c1", "run_command", "echo"));
    ev(&mut app, command_request(22, &command.join("\n")));
    // 20 viewport rows: 17 for the dialog, 5 of them the choices and the keys.
    let shown = screen(&app, 80, 20);
    let expected = "\
Разрешить? echo 1
  ↳ echo 2
  ↳ echo 3
  ↳ echo 4
  ↳ echo 5
  ↳ echo 6
… ещё 19 строк
  ↳ echo 26
  ↳ echo 27
  ↳ echo 28
  ↳ echo 29
  ↳ echo 30
  1. Да (y)
  2. Да, всегда для";
    assert!(shown.contains(expected), "{shown}");
    assert!(
        shown.contains("  4. Нет, с пояснением (Tab)\n↑↓"),
        "{shown}"
    );
    settle(&mut app);
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(22, r#"{"type":"allow"}"#)]
    );
    // A terminal too short for the choices: the same keys answer nothing.
    ev(&mut app, command_request(23, &command.join("\n")));
    app.handle(AppInput::Resize(80, 7));
    settle(&mut app);
    for code in [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Esc] {
        assert!(answer(&mut app, code).is_empty(), "{code:?}");
    }
    assert!(app.approval.is_some());
    // Tall enough again: shown whole, and after the delay it answers.
    app.handle(AppInput::Resize(80, 40));
    settle(&mut app);
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(23, r#"{"type":"allow"}"#)]
    );
}

fn submit(app: &mut App, line: &str) -> Vec<String> {
    type_text(app, line);
    key(app, KeyCode::Enter)
}

fn reply(app: &mut App, reply: HostReply) -> Vec<String> {
    show(&app.handle(AppInput::Host(reply)))
}

#[test]
fn slash_commands_become_ops_host_requests_or_notes() {
    let mut app = app(80);
    let echo = |c: &str| format!("history |› {c}");
    assert_eq!(
        submit(&mut app, "/new"),
        [
            echo("/new"),
            r#"op {"type":"new_conversation"}"#.to_owned(),
            "history Начат новый диалог.".to_owned()
        ]
    );
    assert_eq!(
        submit(&mut app, "/mode plan"),
        [
            echo("/mode plan"),
            r#"op {"type":"set_mode","mode":"plan"}"#.to_owned(),
            "history Режим: plan".to_owned()
        ]
    );
    assert_eq!(app.status.mode, PermissionMode::Plan);
    assert_eq!(
        submit(&mut app, "/mode yolo"),
        [
            echo("/mode yolo"),
            "history Укажите режим: /mode plan | ask | auto-edit | full-auto".to_owned()
        ]
    );
    assert_eq!(
        submit(&mut app, "/compact оставь решения"),
        [
            echo("/compact оставь решения"),
            r#"op {"type":"compact","instruction":"оставь решения"}"#.to_owned()
        ]
    );
    for (command, request) in [
        ("/budget", "Budget"),
        ("/tools", "Tools"),
        ("/mcp", "Mcp"),
        ("/hooks", "Hooks"),
        ("/sessions", "Sessions"),
        ("/resume", "ResumeList"),
    ] {
        assert_eq!(
            submit(&mut app, command),
            [echo(command), format!("host {request}")]
        );
    }
    ev(
        &mut app,
        Event::ConversationStarted {
            conversation_uuid: "conv-1".into(),
        },
    );
    let status = submit(&mut app, "/status");
    assert_eq!(status.len(), 2);
    assert!(
        status[1].starts_with(
            "host Status(StatusSnapshot { session_id: None, conversation: Some(\"conv-1\")"
        ),
        "{status:?}"
    );
    assert!(status[1].contains("mode: Plan"), "{status:?}");
    assert!(
        status[1].ends_with("all: false, width: 80 })"),
        "{status:?}"
    );
    let all = submit(&mut app, "/status all");
    assert!(all[1].ends_with("all: true, width: 80 })"), "{all:?}");
    assert_eq!(
        submit(&mut app, "/status x"),
        [
            echo("/status x"),
            "history Укажите: /status или /status all".to_owned()
        ]
    );
    assert_eq!(
        submit(&mut app, "/what"),
        [
            echo("/what"),
            "history Неизвестная команда (см. /help): /what".to_owned()
        ]
    );
    let help = submit(&mut app, "/help");
    assert!(help[1].contains("/resume"), "{help:?}");
    assert!(help[1].contains("Shift+Tab"), "{help:?}");
    assert_eq!(
        submit(&mut app, "/quit"),
        [echo("/quit"), "quit".to_owned()]
    );
    // Host answers go to the history, escaped.
    assert_eq!(
        reply(
            &mut app,
            HostReply::Text("Лимиты:\n  5 ч: 3 %\x1b[2J\n".into())
        ),
        ["history Лимиты:|  5 ч: 3 %\\x1b[2J"]
    );
    assert_eq!(
        reply(&mut app, HostReply::Error("нет сети".into())),
        ["history ошибка: нет сети"]
    );
}

/// The warning of `/copy` about the text stays in the history; a copy that failed has none.
#[test]
fn the_warning_of_a_copy_goes_to_the_history() {
    let mut app = app(80);
    let done = |copied: Copied, warning: Option<&str>| HostReply::CopiedLast {
        copied,
        warning: warning.map(str::to_owned),
    };
    let warning = "В тексте есть невидимые знаки (1): U+00AD.";
    let shown = format!("history {warning}");
    assert_eq!(
        reply(&mut app, done(Copied::Done, Some(warning))),
        std::slice::from_ref(&shown)
    );
    assert_eq!(
        reply(
            &mut app,
            done(Copied::ByTerminal("код".into()), Some(warning))
        ),
        ["terminal copy код".to_owned(), shown]
    );
    assert!(reply(&mut app, done(Copied::Done, None)).is_empty());
    let failed = Copied::Failed("нет программы".into());
    assert!(reply(&mut app, done(failed, Some(warning))).is_empty());
}

/// The commands of the saved session and of its changes.
#[test]
fn session_commands_become_ops_host_requests_or_notes() {
    let mut app = app(80);
    let echo = |c: &str| format!("history |› {c}");
    for (command, request) in [
        ("/diff", "DiffFiles"),
        ("/diff stat", "Diff"),
        ("/fork", "Fork"),
        ("/export", "Export(\"\")"),
        ("/export мой.md", "Export(\"мой.md\")"),
        ("/copy", "CopyLast(Answer)"),
        ("/copy код", "CopyLast(Code)"),
    ] {
        assert_eq!(
            submit(&mut app, command),
            [echo(command), format!("host {request}")]
        );
    }
    for (command, shown) in [
        (
            "/rename Разбор формы",
            r#"op {"type":"rename","title":"Разбор формы"}"#,
        ),
        ("/rename", "history Укажите: /rename <название>"),
        ("/copy всё", "history Укажите: /copy или /copy код"),
        ("/diff всё", "history Укажите: /diff или /diff stat"),
    ] {
        assert_eq!(submit(&mut app, command), [echo(command), shown.to_owned()]);
    }
}

fn entries(n: usize) -> Vec<ResumeEntry> {
    (1..=n)
        .map(|i| ResumeEntry {
            session_id: format!("s{i}"),
            path: format!("/data/s{i}.jsonl").into(),
            label: format!("2026-12-1{} 10:00  ходов: {i}  задача {i}", i % 10),
            search: format!("задача {i}\n"),
        })
        .collect()
}

#[test]
fn resume_opens_a_selectable_list() {
    let mut app = app(60);
    submit(&mut app, "/resume");
    assert!(reply(&mut app, HostReply::ResumeList(entries(3))).is_empty());
    let shown = screen(&app, 60, 10);
    assert!(
        shown.contains(
            "Сессии этого проекта (новые сверху):\n› 1. 2026-12-11 10:00  ходов: 1  задача 1\n  2. 2026-12-12 10:00  ходов: 2  задача 2\n  3. 2026-12-13 10:00  ходов: 3  задача 3\nбуквы - поиск, ↑↓ - выбор, Enter - продолжить, Esc - отмена"
        ),
        "{shown}"
    );
    // The list has the keyboard: typing does not reach the input, pastes are dropped.
    assert!(key(&mut app, KeyCode::Char('x')).is_empty());
    assert!(key(&mut app, KeyCode::Backspace).is_empty());
    app.handle(AppInput::Paste("text".into()));
    assert!(app.input.is_empty());
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Up);
    assert_eq!(key(&mut app, KeyCode::Enter), ["resume s2"]);
    assert!(app.resume.is_none());
    // Esc closes it without a choice.
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(2)));
    assert!(key(&mut app, KeyCode::Esc).is_empty());
    assert!(app.resume.is_none());
    // A long list scrolls with the highlight.
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(20)));
    for _ in 0..11 {
        key(&mut app, KeyCode::Down);
    }
    let shown = screen(&app, 60, 14);
    assert!(shown.contains("› 12. "), "{shown}");
    assert!(!shown.contains(" 1. 2026"), "{shown}");
    assert_eq!(key(&mut app, KeyCode::Enter), ["resume s12"]);
    // Letters, j and k too, filter; the numbers stay those of the whole list.
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(20)));
    for letter in "задача 1".chars() {
        key(&mut app, KeyCode::Char(letter));
    }
    key(&mut app, KeyCode::Down);
    let shown = screen(&app, 60, 14);
    assert!(shown.contains("Поиск: задача 1\n"), "{shown}");
    assert!(shown.contains("› 10. "), "{shown}");
    assert!(!shown.contains(" 2. "), "{shown}");
    assert_eq!(key(&mut app, KeyCode::Enter), ["resume s10"]);
    // Nothing found: Enter chooses nothing and the list stays.
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(3)));
    key(&mut app, KeyCode::Char('j'));
    assert!(screen(&app, 60, 14).contains("ничего не найдено"));
    assert!(key(&mut app, KeyCode::Enter).is_empty());
    assert!(app.resume.is_some());
    assert!(app.input.is_empty());
}

/// Del asks in the list and only `y` deletes; Ctrl+A archives; letters stay the search. A
/// session leaves the list only when the host says it is gone.
#[test]
fn a_session_is_deleted_or_archived_from_the_resume_list() {
    let mut app = app(60);
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(3)));
    let shown = screen(&app, 60, 12);
    assert!(shown.contains("Del - удалить, Ctrl+A - в архив"), "{shown}");
    key(&mut app, KeyCode::Down);
    assert!(key(&mut app, KeyCode::Delete).is_empty());
    let shown = screen(&app, 60, 12);
    assert!(
        shown.contains("Удалить сессию 2? y - да, n - нет"),
        "{shown}"
    );
    // Neither Enter nor another letter answers; `n` and Esc close the question only.
    for code in [
        KeyCode::Enter,
        KeyCode::Char('d'),
        KeyCode::Down,
        KeyCode::Char('n'),
    ] {
        assert!(screen(&app, 60, 12).contains("Удалить сессию"), "{code:?}");
        assert!(answer(&mut app, code).is_empty(), "{code:?}");
    }
    assert!(!screen(&app, 60, 12).contains("Удалить сессию"));
    key(&mut app, KeyCode::Delete);
    assert!(key(&mut app, KeyCode::Esc).is_empty());
    assert!(app.resume.is_some());
    key(&mut app, KeyCode::Delete);
    // "н" is on the key of "y".
    assert_eq!(
        answer(&mut app, KeyCode::Char('н')),
        ["host DeleteSession(\"/data/s2.jsonl\")"]
    );
    assert_eq!(app.resume.as_ref().unwrap().entries.len(), 3);
    assert_eq!(reply(&mut app, gone(2)), ["history нет её"]);
    assert_eq!(
        ctrl(&mut app, 'a'),
        ["host ArchiveSession(\"/data/s3.jsonl\")"]
    );
    reply(&mut app, gone(3));
    assert_eq!(app.resume.as_ref().unwrap().entries.len(), 1);
    reply(&mut app, gone(1));
    assert!(app.resume.is_none());
    // `a` and `d` are typed; with nothing found there is nothing to delete or archive.
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(3)));
    key(&mut app, KeyCode::Char('a'));
    key(&mut app, KeyCode::Char('d'));
    assert!(key(&mut app, KeyCode::Delete).is_empty());
    assert!(ctrl(&mut app, 'a').is_empty());
    let shown = screen(&app, 60, 12);
    assert!(shown.contains("Поиск: ad\n"), "{shown}");
    assert!(!shown.contains("Удалить сессию"), "{shown}");
}

/// Text pasted at the question about a deletion answers neither yes nor no, whatever it begins with
/// and however the terminal passes it on; a typed `y` still answers.
#[test]
fn a_paste_does_not_answer_the_question_about_a_deletion() {
    for text in ["yes", "y\n", "начни", "\ny", "next", "тесты"] {
        for gap in [Some(BURST_GAP / 4), Some(Duration::from_millis(25)), None] {
            let mut app = app(60);
            submit(&mut app, "/resume");
            reply(&mut app, HostReply::ResumeList(entries(3)));
            key(&mut app, KeyCode::Delete);
            let mut fx = if let Some(gap) = gap {
                let code = |c| match c {
                    '\n' => KeyCode::Enter,
                    c => KeyCode::Char(c),
                };
                let codes: Vec<KeyCode> = text.chars().map(code).collect();
                advance(TYPING);
                burst(&mut app, &codes, gap)
            } else {
                show(&app.handle(AppInput::Paste(text.into())))
            };
            advance(Duration::from_millis(500));
            fx.extend(show(&tick_now(&mut app)));
            assert!(fx.is_empty(), "{text:?}: {fx:?}");
            let shown = screen(&app, 60, 12);
            assert!(shown.contains("Удалить сессию 1?"), "{text:?}: {shown}");
            if gap.is_some() {
                assert!(answer(&mut app, KeyCode::Char('y')).is_empty());
            }
            assert_eq!(
                answer(&mut app, KeyCode::Char('y')),
                ["host DeleteSession(\"/data/s1.jsonl\")"]
            );
        }
    }
}

#[test]
fn a_line_break_or_more_text_keeps_the_deletion_question_open() {
    for next in [
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
    ] {
        for tick in [false, true] {
            let mut app = app(60);
            submit(&mut app, "/resume");
            reply(&mut app, HostReply::ResumeList(entries(3)));
            key(&mut app, KeyCode::Delete);
            assert!(key(&mut app, KeyCode::Char('y')).is_empty());
            advance(TYPING);
            if tick {
                assert!(tick_now(&mut app).is_empty());
            }
            assert!(app.handle(AppInput::Key(next, now())).is_empty());
            advance(ANSWER_DELAY);
            assert!(tick_now(&mut app).is_empty());
            assert!(!app.removal_pending());
            assert!(screen(&app, 60, 12).contains("Удалить сессию 1?"));
        }
    }
}

/// The host's answer that the session of `entries` number `n` is gone.
fn gone(n: usize) -> HostReply {
    HostReply::SessionGone {
        path: format!("/data/s{n}.jsonl").into(),
        note: "нет её".into(),
    }
}

/// `/resume` with three sessions, the deletion of the first one asked for and not answered.
fn removing_first() -> App {
    let mut app = app(60);
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(3)));
    key(&mut app, KeyCode::Delete);
    answer(&mut app, KeyCode::Char('y'));
    assert!(app.removal_pending());
    app
}

#[test]
fn a_session_being_deleted_is_marked_and_takes_no_action() {
    let mut app = removing_first();
    let shown = screen(&app, 60, 12);
    assert!(shown.contains("1. удаляется… 2026-12-11"), "{shown}");
    for code in [KeyCode::Enter, KeyCode::Delete] {
        assert!(key(&mut app, code).is_empty(), "{code:?}");
    }
    assert!(ctrl(&mut app, 'a').is_empty());
    assert!(!screen(&app, 60, 12).contains("Удалить сессию"));
    // The other rows are as usual.
    key(&mut app, KeyCode::Down);
    assert_eq!(
        ctrl(&mut app, 'a'),
        ["host ArchiveSession(\"/data/s2.jsonl\")"]
    );
    let kept = HostReply::SessionKept {
        path: "/data/s1.jsonl".into(),
        why: "нет связи".into(),
    };
    let said = reply(&mut app, kept);
    assert!(said[0].contains("нет связи"), "{said:?}");
    assert!(!app.removal_pending());
    assert!(!screen(&app, 60, 12).contains("удаляется"));
}

/// A row above the highlighted one goes: the highlight stays on its session.
#[test]
fn the_highlight_stays_on_its_session_when_a_row_above_goes() {
    let mut app = app(60);
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(3)));
    key(&mut app, KeyCode::Down);
    reply(&mut app, gone(1));
    key(&mut app, KeyCode::Delete);
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        ["host DeleteSession(\"/data/s2.jsonl\")"]
    );
}

/// The question names the session and the server, on a low screen too.
#[test]
fn the_question_about_a_deletion_is_seen_on_a_low_screen() {
    let mut app = app(60);
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(3)));
    key(&mut app, KeyCode::Delete);
    let low = screen(&app, 60, 4);
    for part in [
        "Удалить сессию 1? y - да, n - нет",
        "Вместе с диалогом на сервере:",
        "2026-12-11 10:00",
        "задача 1",
    ] {
        assert!(low.contains(part), "{part}: {low}");
    }
    let tall = screen(&app, 60, 12);
    assert!(tall.contains("в истории ввода"), "{tall}");
}

/// The screen is left while a deletion runs: its answer is waited for, but not for ever.
#[tokio::test]
async fn a_deletion_left_behind_is_waited_for_within_a_limit() {
    let limit = Duration::from_millis(50);
    let (replies, mut received) = tokio::sync::mpsc::unbounded_channel();
    let mut app = removing_first();
    replies.send(gone(1)).unwrap();
    assert!(
        await_removals(&mut app, &mut received, limit)
            .await
            .is_empty()
    );
    assert!(!app.removal_pending());

    let mut app = removing_first();
    let unconfirmed = await_removals(&mut app, &mut received, limit).await;
    assert_eq!(unconfirmed, [std::path::PathBuf::from("/data/s1.jsonl")]);
    assert!(!app.removal_pending());
}

/// The branch `/fork` made: its note, then the switch, with the mode kept for it.
#[test]
fn a_fork_is_said_and_switched_to() {
    let mut app = app(80);
    let entry = entries(1).remove(0);
    let forked = HostReply::Forked {
        entry,
        note: "ветка".into(),
    };
    assert_eq!(
        reply(&mut app, forked.clone()),
        ["history ветка", "resume s1"]
    );
    assert_eq!(app.take_fork_mode(), Some(app.status.mode));
    assert_eq!(app.take_fork_mode(), None);
    // One that arrives once a turn runs is not switched to.
    ev(&mut app, Event::TurnStarted);
    let shown = reply(&mut app, forked);
    assert!(
        !shown.iter().any(|line| line.starts_with("resume")),
        "{shown:?}"
    );
}

#[test]
fn resume_with_a_number_picks_without_the_list() {
    let mut app = app(60);
    submit(&mut app, "/resume 2");
    assert_eq!(
        reply(&mut app, HostReply::ResumeList(entries(3))),
        ["resume s2"]
    );
    assert!(app.resume.is_none());
    submit(&mut app, "/resume 9");
    assert_eq!(
        reply(&mut app, HostReply::ResumeList(entries(3))),
        ["history Нет сессии с таким номером: 9"]
    );
    submit(&mut app, "/resume");
    assert_eq!(
        reply(&mut app, HostReply::ResumeList(Vec::new())),
        ["history Других сессий в этом проекте нет."]
    );
}

/// Every cell's colors (foreground, background, underline) are the terminal's defaults.
fn assert_no_colors(app: &App, width: u16, height: u16) {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|f| draw(app, f)).unwrap();
    let buf = terminal.backend().buffer();
    for y in 0..height {
        for x in 0..width {
            let cell = &buf[(x, y)];
            assert_eq!(cell.fg, Color::Reset, "fg at {x},{y}");
            assert_eq!(cell.bg, Color::Reset, "bg at {x},{y}");
        }
    }
}

#[test]
fn no_color_leaves_no_colors_in_the_buffer() {
    let t0 = Instant::now();
    let options = |no_color| AppOptions {
        width: 80,
        height: 30,
        no_color,
        mode: PermissionMode::Ask,
        trusted: false,
    };
    let build = |no_color: bool| {
        let mut app = App::new(options(no_color));
        tick(&mut app, t0);
        ev(&mut app, Event::TurnStarted);
        ev(
            &mut app,
            Event::TextDelta {
                text: "# Заголовок\n```rust\nfn main() {}\n".into(),
            },
        );
        ev(&mut app, started("e1", "edit_file", "a.rs"));
        ev(&mut app, started("c9", "run_command", "cargo test"));
        ev(&mut app, approval_request(1, ApprovalKind::Tool));
        ctrl(&mut app, 'c');
        app
    };
    let colored = build(false);
    let mut terminal = Terminal::new(TestBackend::new(80, 30)).unwrap();
    terminal.draw(|f| draw(&colored, f)).unwrap();
    let buf = terminal.backend().buffer();
    let any_color = (0..30).any(|y| (0..80).any(|x| buf[(x, y)].fg != Color::Reset));
    assert!(any_color, "the colored screen has colors");
    let mut plain = build(true);
    // Ctrl+C interrupted: ask again, and add the resume list and the quit hint.
    ev(&mut plain, approval_request(2, ApprovalKind::Tool));
    assert_no_colors(&plain, 80, 30);
    key(&mut plain, KeyCode::Esc);
    ev(&mut plain, completed());
    ctrl(&mut plain, 'c');
    assert!(plain.quit_armed());
    assert_no_colors(&plain, 80, 30);
    submit(&mut plain, "/resume");
    reply(&mut plain, HostReply::ResumeList(entries(3)));
    assert_no_colors(&plain, 80, 30);
}

#[test]
fn a_resize_relays_the_viewport_and_40_columns_keep_the_input() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    ev(
        &mut app,
        Event::TextDelta {
            text: "строка ".repeat(30),
        },
    );
    ev(
        &mut app,
        started("c9", "run_command", "cargo test --workspace --all-features"),
    );
    type_text(&mut app, "следующий вопрос");
    assert!(app.handle(AppInput::Resize(40, 12)).is_empty());
    assert_eq!(app.width(), 40);
    let shown = screen(&app, 40, 8);
    let rows: Vec<&str> = shown.lines().collect();
    assert_eq!(rows.len(), 8);
    assert_eq!(rows[6], "› следующий вопрос");
    assert!(rows[7].starts_with("⠋ думает…"), "{shown}");
    assert_eq!(rows[5], "─".repeat(40));
    for row in &rows {
        assert!(row.width() <= 40, "{row}");
    }
    // The streamed text is re-wrapped to the new width.
    assert!(rows[..5].iter().any(|r| r.starts_with("строка")), "{shown}");
    // Even a 3-row viewport keeps the input and the status line.
    let shown = screen(&app, 40, 3);
    assert!(shown.contains("› следующий вопрос"), "{shown}");
}

/// A `/resume` list that arrives once a turn runs is not opened; choosing a session
/// leaves nothing of the old one (turn, conversation, context) in the reused app.
#[test]
fn a_resume_list_during_a_turn_is_ignored_and_resuming_resets_the_session_state() {
    let mut app = app(80);
    ev(
        &mut app,
        Event::ConversationStarted {
            conversation_uuid: "conv-old".into(),
        },
    );
    ev(
        &mut app,
        Event::Usage {
            prompt_tokens: 0,
            cached_tokens: 0,
            completion_tokens: 5,
            context_tokens: 500,
            max_context: 1000,
        },
    );
    let fx = submit(&mut app, "/resume");
    assert!(fx.contains(&"host ResumeList".to_owned()), "{fx:?}");
    let fx = submit(&mut app, "вопрос");
    assert!(
        fx.last().unwrap().starts_with(r#"op {"type":"user_input""#),
        "{fx:?}"
    );
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, started("c1", "run_command", "sleep 5"));
    assert_eq!(
        reply(&mut app, HostReply::ResumeList(entries(2))),
        ["history дождитесь конца ответа или прервите его (Ctrl+C)"]
    );
    assert!(app.resume.is_none());
    let fx = key(&mut app, KeyCode::Enter);
    assert!(!fx.iter().any(|f| f.starts_with("resume")), "{fx:?}");
    ev(&mut app, completed());

    // An open list closes when a turn starts.
    submit(&mut app, "/resume");
    reply(&mut app, HostReply::ResumeList(entries(2)));
    assert!(app.resume.is_some());
    ev(&mut app, Event::TurnStarted);
    assert!(app.resume.is_none());
    ev(&mut app, completed());

    submit(&mut app, "/resume 2");
    assert_eq!(
        reply(&mut app, HostReply::ResumeList(entries(2))),
        ["resume s2"]
    );
    assert!(app.turn.is_none() && app.approval.is_none() && app.resume.is_none());
    assert_eq!(app.status.context_percent, None);
    let fx = submit(&mut app, "/status");
    assert!(
        fx.iter().any(|f| f.contains("conversation: None")),
        "{fx:?}"
    );
}

/// During a turn the second Ctrl+C within two seconds of the first (the interrupt is
/// asked for, the engine has not answered) quits; a later one asks again.
#[test]
fn a_second_ctrl_c_during_a_turn_quits() {
    let t0 = Instant::now();
    let mut app = app_at(t0);
    ev(&mut app, Event::TurnStarted);
    assert_eq!(ctrl(&mut app, 'c'), [r#"op {"type":"interrupt"}"#]);
    assert!(screen(&app, 80, 6).contains("Ctrl+C ещё раз - выход"));
    assert_eq!(ctrl(&mut app, 'c'), ["quit"]);

    let mut app = app_at(t0);
    ev(&mut app, Event::TurnStarted);
    assert_eq!(ctrl(&mut app, 'c'), [r#"op {"type":"interrupt"}"#]);
    tick(&mut app, t0 + Duration::from_millis(2500));
    assert_eq!(ctrl(&mut app, 'c'), [r#"op {"type":"interrupt"}"#]);
    assert_eq!(ctrl(&mut app, 'c'), ["quit"]);

    // From the approval dialog: the first press closes it and interrupts, the second quits.
    let mut app = asking(31);
    tick(&mut app, t0);
    assert_eq!(ctrl(&mut app, 'c'), [r#"op {"type":"interrupt"}"#]);
    assert!(app.approval.is_none());
    assert_eq!(ctrl(&mut app, 'c'), ["quit"]);

    // The turn ended after the first press: the idle rule applies (two more presses).
    let mut app = app_at(t0);
    ev(&mut app, Event::TurnStarted);
    assert_eq!(ctrl(&mut app, 'c'), [r#"op {"type":"interrupt"}"#]);
    ev(&mut app, Event::TurnInterrupted);
    assert!(ctrl(&mut app, 'c').is_empty());
    assert_eq!(ctrl(&mut app, 'c'), ["quit"]);
}

fn server_started(id: &str, name: &str, summary: &str) -> Event {
    Event::ToolCallStarted {
        call_id: id.into(),
        name: name.into(),
        summary: summary.into(),
        kind: ToolKind::Server,
    }
}

/// A server call's line keeps running after `accepted` and leaves for the history with
/// the summary of its result under it.
#[test]
fn server_tool_line_waits_for_its_result_and_shows_its_summary() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    ev(
        &mut app,
        server_started(
            "s1",
            "mcp__knowledge-hub__Search_ITS",
            "Поиск по ИТС: \"дата сеанса\"",
        ),
    );
    assert!(ev(&mut app, finished("s1", CallStatus::Accepted, "")).is_empty());
    // Its own line spins: no second "выполняется на сервере" line.
    ev(
        &mut app,
        Event::ServerToolProgress {
            name: "mcp__knowledge-hub__Search_ITS".into(),
        },
    );
    let shown = screen(&app, 80, 12);
    assert!(shown.contains("Поиск по ИТС: \"дата сеанса\""), "{shown}");
    assert!(!shown.contains("выполняется на сервере"), "{shown}");
    assert_eq!(
        ev(
            &mut app,
            Event::ServerToolResult {
                call_id: "s1".into(),
                name: "mcp__knowledge-hub__Search_ITS".into(),
                status: CallStatus::Ok,
                summary: "найдено: 6 - ДатаСеанса".into(),
            }
        ),
        ["history ● Поиск по ИТС: \"дата сеанса\" ✓|  ⎿ найдено: 6 - ДатаСеанса"]
    );
}

/// An unknown server tool is shown by its name; a progress line without a call of its own names
/// the known tool in Russian.
#[test]
fn unknown_server_tool_keeps_its_name() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    ev(
        &mut app,
        server_started("x1", "other_tool", "other_tool {}"),
    );
    ev(&mut app, finished("x1", CallStatus::Accepted, ""));
    assert_eq!(
        ev(
            &mut app,
            Event::ServerToolResult {
                call_id: "x1".into(),
                name: "other_tool".into(),
                status: CallStatus::Ok,
                summary: "строка".into(),
            }
        ),
        ["history ● other_tool {} ✓|  ⎿ строка"]
    );
    ev(
        &mut app,
        Event::ServerToolProgress {
            name: "mcp__web__fetch".into(),
        },
    );
    let shown = screen(&app, 80, 12);
    assert!(
        shown.contains("выполняется на сервере: Загрузка веб-страницы"),
        "{shown}"
    );
}

/// The in-a-row limit question: continue -> `allow`, stop -> `deny` (the engine stops the
/// turn); no "always", no comment field.
#[test]
fn limit_dialog_choices_send_their_exact_ops() {
    let allow = r#"{"type":"allow"}"#;
    let deny = r#"{"type":"deny","comment":null}"#;
    for (k, decision) in [
        (KeyCode::Char('y'), allow),
        (KeyCode::Char('1'), allow),
        (KeyCode::Char('n'), deny),
        (KeyCode::Char('2'), deny),
        (KeyCode::Esc, deny),
    ] {
        let mut app = app(80);
        ev(&mut app, Event::TurnStarted);
        ev(&mut app, approval_request(8, ApprovalKind::ServerToolLimit));
        settle(&mut app);
        assert!(key(&mut app, KeyCode::Char('a')).is_empty(), "{k:?}");
        assert!(key(&mut app, KeyCode::Tab).is_empty(), "{k:?}");
        assert_eq!(answer(&mut app, k), [approval_op(8, decision)], "{k:?}");
        assert!(app.approval.is_none());
    }
}

/// A dangerous command (full-auto asks with the danger as the reason): the dialog names the
/// danger once and has no "always" choice; `a` and `4` do not answer.
#[test]
fn a_dangerous_command_dialog_names_the_danger_and_has_no_always() {
    let mut app = app(80);
    ev(&mut app, Event::TurnStarted);
    ev(
        &mut app,
        started("c1", "run_command", "cargo test; rm -rf x"),
    );
    ev(
        &mut app,
        Event::ApprovalRequested {
            request_id: 31,
            call_id: Some("c1".into()),
            kind: ApprovalKind::Tool,
            summary: "cargo test; rm -rf x".into(),
            risk: Some(Risk::Execute),
            reason: Some("опасная команда: удаление файлов".into()),
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        },
    );
    let shown = screen(&app, 80, 10);
    assert!(
        shown.contains(
            "Разрешить? cargo test; rm -rf x\n  опасная команда: удаление файлов\n  1. Да (y)\n  2. Нет (n)\n  3. Нет, с пояснением (Tab)"
        ),
        "{shown}"
    );
    assert_eq!(shown.matches("удаление файлов").count(), 1, "{shown}");
    assert!(!shown.contains("всегда"), "{shown}");
    settle(&mut app);
    assert!(answer(&mut app, KeyCode::Char('a')).is_empty());
    assert!(answer(&mut app, KeyCode::Char('4')).is_empty());
    assert!(app.approval.is_some());
    assert_eq!(
        answer(&mut app, KeyCode::Char('y')),
        [approval_op(31, r#"{"type":"allow"}"#)]
    );
}

/// `--yolo`: the status line says `full-auto, без подтверждений` while the mode is full-auto,
/// and the plain mode after a switch to another one.
#[test]
fn the_status_line_says_when_confirmations_are_off() {
    let mut app = App::new(AppOptions {
        width: 100,
        height: 20,
        no_color: false,
        mode: PermissionMode::FullAuto,
        trusted: true,
    });
    app.set_confirmations(Confirmations::SkipAll);
    let last = |app: &App| screen(app, 100, 4).lines().last().unwrap().to_owned();
    assert_eq!(
        last(&app),
        "режим: full-auto, без подтверждений · ✓ доверенный"
    );
    assert_eq!(
        submit(&mut app, "/mode ask"),
        [
            "history |› /mode ask".to_owned(),
            r#"op {"type":"set_mode","mode":"ask"}"#.to_owned(),
            "history Режим: ask".to_owned(),
        ]
    );
    assert_eq!(last(&app), "режим: ask · ✓ доверенный");
    submit(&mut app, "/mode full-auto");
    assert_eq!(
        last(&app),
        "режим: full-auto, без подтверждений · ✓ доверенный"
    );
    // Without the switch: the plain mode.
    let mut plain_app = App::new(AppOptions {
        width: 100,
        height: 20,
        no_color: false,
        mode: PermissionMode::FullAuto,
        trusted: true,
    });
    plain_app.set_confirmations(Confirmations::Normal);
    assert_eq!(last(&plain_app), "режим: full-auto · ✓ доверенный");
}

/// `.workmate`: a command with a Cyrillic name is sent expanded with its first line shown; a
/// skill with a `!tool(...)` call asks the host to run it and is sent with the result; `/help`
/// lists both after the built-in commands.
#[test]
fn workmate_commands_and_skills_are_expanded_and_sent() {
    use naparnik_core::workmate::{Catalog, LoadOptions, Locations};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let wm = home.join(".workmate");
    std::fs::create_dir_all(wm.join("commands")).unwrap();
    std::fs::create_dir_all(wm.join("skills/s/tools")).unwrap();
    std::fs::write(wm.join("commands/map.pdf.md"), "map").unwrap();
    std::fs::write(wm.join("commands/scan.pdf-print.md"), "print").unwrap();
    std::fs::write(
        wm.join("commands/план.md"),
        "План: {{ARGUMENTS}}\nвторая строка",
    )
    .unwrap();
    std::fs::write(
        wm.join("skills/s/SKILL.md"),
        "---\ndescription: навык\n---\nНачало !tool('r') конец",
    )
    .unwrap();
    std::fs::write(
        wm.join("skills/s/tools/r.json"),
        r#"{"name": "Read", "arguments": {"path": "a"}}"#,
    )
    .unwrap();
    let catalog = Catalog::load(
        &Locations {
            user: Some(home),
            workspace: None,
            project: tmp.path().join("p"),
        },
        LoadOptions {
            enabled: true,
            project_trusted: false,
            tools: vec!["read_file".into()],
            cwd: tmp.path().to_path_buf(),
            ..LoadOptions::default()
        },
    );
    let mut app = app(80);
    app.set_workmate(std::sync::Arc::new(catalog));
    for input in ["/map.pdf", "/scan.pdf", "/SCAN.pdf"] {
        assert!(app.handle(AppInput::Paste(input.into())).is_empty());
        assert_eq!(app.input.text(), input);
        app.input.clear();
    }
    let fx = submit(&mut app, "/план сделать X");
    assert_eq!(
        fx,
        [
            "history |› /план сделать X".to_owned(),
            "history   План: сделать X".to_owned(),
            r#"op {"type":"user_input","text":"/план сделать X\n\n[naparnik command]\nПлан: сделать X\nвторая строка"}"#.to_owned(),
        ]
    );
    // The name typed in full is the first completion: a bare `/s` + Enter runs the skill, not
    // `/sessions` (the first fuzzy match before the fix).
    let fx = submit(&mut app, "/s");
    assert!(fx[0].starts_with("history |› /s"), "{fx:?}");
    assert!(!fx.iter().any(|l| l.contains("Sessions")), "{fx:?}");
    assert_eq!(fx[1], "history   Начало [Read] конец", "{fx:?}");
    assert!(fx[2].starts_with("host SkillTools {"), "{fx:?}");
    let _ = reply(
        &mut app,
        HostReply::SkillResults {
            id: 1,
            results: vec!["<файл>".into()],
            warnings: Vec::new(),
        },
    );
    // With arguments.
    let fx = submit(&mut app, "/s сейчас");
    assert_eq!(fx[1], "history   Начало [Read] конец", "{fx:?}");
    assert!(fx[2].starts_with("host SkillTools {"), "{fx:?}");
    assert_eq!(fx.len(), 3, "{fx:?}");
    let fx = reply(
        &mut app,
        HostReply::SkillResults {
            id: 2,
            results: vec!["<файл>".into()],
            warnings: vec!["предупреждение".into()],
        },
    );
    assert_eq!(
        fx,
        [
            "history предупреждение".to_owned(),
            r#"op {"type":"user_input","text":"/s сейчас\n\n[naparnik command]\nНачало <файл> конец\n\nсейчас"}"#.to_owned(),
        ]
    );
    let help = submit(&mut app, "/help").join("\n");
    let builtin = help.find("/quit").unwrap();
    let ours = help.find("Команды .workmate:").unwrap();
    assert!(builtin < ours, "{help}");
    assert!(
        help.contains("(пользователь) План: {{ARGUMENTS}}"),
        "{help}"
    );
    assert!(help.contains("/s"), "{help}");
}

/// `/context [all]` asks the host for the report with the last answer's numbers; they are
/// forgotten with a new context (`/new`, a compaction); a wrong argument gets the usage hint;
/// completion and `/help` offer the command.
#[test]
fn context_asks_the_host_with_the_last_usage() {
    let mut app = app(100);
    let echo = |c: &str| format!("history |› {c}");
    assert_eq!(
        submit(&mut app, "/context"),
        [
            echo("/context"),
            "host Context { all: false, usage: None }".to_owned()
        ]
    );
    let usage = |prompt| Event::Usage {
        prompt_tokens: prompt,
        cached_tokens: 1024,
        completion_tokens: 30,
        context_tokens: prompt + 30,
        max_context: 384_000,
    };
    ev(&mut app, Event::TurnStarted);
    ev(&mut app, usage(900));
    ev(&mut app, usage(1200));
    ev(
        &mut app,
        Event::TurnCompleted {
            last_message_uuid: Some("a1".into()),
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        },
    );
    let with = "usage: Some(LastUsage { prompt_tokens: 1200, cached_tokens: 1024, \
                max_context: 384000 }) }";
    assert_eq!(
        submit(&mut app, "/context"),
        [
            echo("/context"),
            format!("host Context {{ all: false, {with}")
        ]
    );
    assert_eq!(
        submit(&mut app, "/context all"),
        [
            echo("/context all"),
            format!("host Context {{ all: true, {with}")
        ]
    );
    assert_eq!(
        submit(&mut app, "/context всё"),
        [
            echo("/context всё"),
            "history Укажите: /context или /context all".to_owned()
        ]
    );
    // A compaction starts a new context.
    ev(
        &mut app,
        Event::Compacted {
            status: "ok".into(),
        },
    );
    assert_eq!(
        submit(&mut app, "/context")[1],
        "host Context { all: false, usage: None }"
    );
    ev(&mut app, usage(1500));
    let _ = submit(&mut app, "/new");
    assert_eq!(
        submit(&mut app, "/context")[1],
        "host Context { all: false, usage: None }"
    );
    // The host's report goes to the history.
    assert_eq!(
        reply(
            &mut app,
            HostReply::Text("Контекст разговора:\n  a  ~1 ток.".into())
        ),
        ["history Контекст разговора:|  a  ~1 ток."]
    );
    // Completion and `/help`.
    type_text(&mut app, "/conte");
    assert!(app.input.is_popup_open());
    let shown = screen(&app, 100, 10);
    assert!(shown.contains("/context"), "{shown}");
    app.input.clear();
    let help = submit(&mut app, "/help").join("\n");
    assert!(help.contains("/context"), "{help}");
    assert!(help.contains("служебный"), "{help}");
}
