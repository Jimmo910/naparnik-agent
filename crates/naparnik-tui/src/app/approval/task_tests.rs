use crossterm::event::{MouseEvent, MouseEventKind};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Op, ToolKind};
use ratatui::{Terminal, backend::TestBackend};
use std::time::Duration;

use super::*;
use crate::app::{ANSWER_DELAY, App, AppEffect, AppInput, AppOptions, BURST_GAP, draw};

fn open(width: u16, task: &str, agent: Option<AgentQuestion>) -> App {
    open_with_tools(width, task, agent, &["run_agent"])
}

fn started_turn(width: u16) -> App {
    let mut app = App::new(AppOptions {
        width,
        height: 24,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    app.set_adaptive_screen(true);
    app.handle(AppInput::Engine(Event::TurnStarted));
    app
}

fn open_with_tools(width: u16, task: &str, agent: Option<AgentQuestion>, tools: &[&str]) -> App {
    let mut app = started_turn(width);
    for &name in tools {
        app.handle(AppInput::Engine(Event::ToolCallStarted {
            call_id: "c1".into(),
            name: name.into(),
            summary: "research: files".into(),
            kind: ToolKind::Client,
        }));
    }
    app.handle(AppInput::Engine(Event::ApprovalRequested {
        request_id: 7,
        call_id: Some("c1".into()),
        kind: ApprovalKind::Tool,
        summary: "research: files".into(),
        risk: Some(Risk::Execute),
        reason: agent.is_none().then(|| "ask".into()),
        preview: Some(task.into()),
        agent,
        reads_outside: Vec::new(),
        always: None,
    }));
    app
}

fn command(width: u16, summary: String) -> App {
    let mut app = started_turn(width);
    app.approval = Some(ApprovalPrompt::new(
        7,
        ApprovalKind::Unsandboxed,
        summary,
        Some(Risk::Execute),
        None,
        None,
        Some("run_command"),
    ));
    app
}

fn screen(app: &App) -> String {
    let mut term = Terminal::new(TestBackend::new(app.width(), app.height())).unwrap();
    term.draw(|frame| draw(app, frame)).unwrap();
    term.backend()
        .buffer()
        .content()
        .chunks(usize::from(app.width()))
        .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
        .map(|line| format!("{}\n", line.trim_end()))
        .collect()
}

fn press(app: &mut App, at: &mut Instant, code: KeyCode) -> Vec<AppEffect> {
    app.handle(AppInput::Tick(*at));
    *at += ANSWER_DELAY + BURST_GAP;
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    let mut effects = app.handle(AppInput::Key(key, *at));
    screen(app);
    *at += ANSWER_DELAY;
    effects.extend(app.handle(AppInput::Tick(*at)));
    effects
}

fn answer(decision: Decision) -> AppEffect {
    AppEffect::SendOp(Op::Approval {
        request_id: 7,
        decision,
    })
}

const START: Option<AgentQuestion> = Some(AgentQuestion::Start { sandboxed: true });

fn scroll_after_paste(app: &mut App, hint: &str, ignored: &[KeyCode]) {
    assert!(!screen(app).contains("TAIL"));
    assert!(app.handle(AppInput::Paste("draft".into())).is_empty());
    let mut at = Instant::now();
    let mut shown = screen(app);
    for &code in ignored {
        assert!(shown.lines().any(|line| line == hint), "{shown}");
        assert!(press(app, &mut at, code).is_empty());
        assert!(app.approval.as_ref().unwrap().comment.is_none());
        shown = screen(app);
    }
    for _ in 0..40 {
        if shown.contains("TAIL") {
            break;
        }
        assert!(shown.lines().any(|line| line == hint), "{shown}");
        at += ANSWER_DELAY;
        let down = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
        assert!(app.handle(AppInput::Key(down, at)).is_empty());
        shown = screen(app);
    }
    assert!(shown.contains("TAIL"), "{shown}");
    assert!(
        shown.lines().any(|line| line.contains("текст не принят")
            && line.contains("y/n")
            && line.contains("Tab")),
        "{shown}"
    );
    assert_eq!(
        press(app, &mut at, KeyCode::Char('y')),
        [answer(Decision::Allow)]
    );
}

#[test]
fn a_refused_paste_prompts_to_scroll_before_answering_a_long_command() {
    // `n` refuses a command before its end is on screen (see
    // `a_refusal_before_the_end_of_a_command_is_taken`), so it is not among the ignored keys.
    let ignored = [KeyCode::Char('y'), KeyCode::Tab];
    for width in [39, 40, 59, 60, 79, 80] {
        let mut app = command(width, format!("{}echo TAIL", "echo step\n".repeat(30)));
        let hint = match width {
            39 => "текст не принят · PgDn до конца",
            40 | 59 => "текст не принят · сначала листайте: PgDn",
            _ => "текст не принят · сначала долистайте команду до конца (PgDn)",
        };
        scroll_after_paste(&mut app, hint, &ignored);
    }
}

#[test]
fn a_refused_paste_offers_only_refusal_until_the_task_has_been_read() {
    for width in [39, 40, 59, 60, 79, 80] {
        let task = format!("{}TAIL", "step\n".repeat(30));
        let mut app = open(width, &task, START);
        let hint = "текст не принят · повторите n или Tab";
        scroll_after_paste(&mut app, hint, &[KeyCode::Char('y')]);

        let mut low = open(width, &task, START);
        low.handle(AppInput::Paste("draft".into()));
        let prompt = low.approval.as_ref().unwrap();
        let lines = prompt.window(width, Theme::default(), 6);
        assert!(lines[0].to_string().contains("Увеличьте высоту окна"));
        assert_eq!(lines.last().unwrap().to_string(), hint);
    }
}

#[test]
fn the_refusal_keys_in_the_paste_hint_work_on_the_first_task_page() {
    for code in [KeyCode::Char('n'), KeyCode::Tab] {
        let mut app = open(40, &"step\n".repeat(30), START);
        app.handle(AppInput::Paste("draft".into()));
        let shown = screen(&app);
        assert!(shown.contains(text::TASK_SCROLL_HINT), "{shown}");
        assert!(shown.contains("повторите n или Tab"), "{shown}");
        let fx = press(&mut app, &mut Instant::now(), code);
        if code == KeyCode::Tab {
            assert!(fx.is_empty());
            assert_eq!(app.approval.as_ref().unwrap().comment.as_deref(), Some(""));
        } else {
            assert_eq!(fx, [answer(Decision::Deny { comment: None })]);
        }
    }
}

#[test]
fn a_low_window_replaces_only_the_key_legend_with_the_paste_hint() {
    let mut app = command(60, "echo first\necho last".into());
    app.handle(AppInput::Resize(60, 18));
    let first = screen(&app);
    let (body, _) = first.split_once("↑↓ и Enter").unwrap();
    assert!(body.contains("echo last") && body.contains("Нет, с пояснением (Tab)"));
    assert!(app.handle(AppInput::Paste("draft".into())).is_empty());
    let shown = screen(&app);
    let (before_hint, _) = shown
        .split_once("текст не принят · y/n, Tab — пояснение")
        .unwrap();
    assert_eq!(before_hint, body);
    assert!(!shown.contains("↑↓ и Enter"), "{shown}");
    let yes = press(&mut app, &mut Instant::now(), KeyCode::Char('y'));
    assert_eq!(yes, [answer(Decision::Allow)]);
}

#[test]
fn an_ask_rule_question_uses_the_latest_call_with_its_id() {
    let task = "step\n".repeat(30);
    let mut app = open_with_tools(80, &task, None, &["read_file", "run_agent"]);
    let first = screen(&app);
    assert!(
        first.contains("Чтобы разрешить, долистайте до конца"),
        "{first}"
    );
    assert!(press(&mut app, &mut Instant::now(), KeyCode::Char('y')).is_empty());
}

#[test]
fn the_start_question_selects_the_full_task_view() {
    for tools in [&[][..], &["read_file"]] {
        let task = format!("{}TAIL", "x".repeat(996));
        let mut app = open_with_tools(80, &task, START, tools);
        let mut at = Instant::now();
        let first = screen(&app);
        assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
        assert!(first.contains("PgDn") && !first.contains("TAIL"), "{first}");
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        assert!(screen(&app).contains("TAIL"));
        assert_eq!(
            press(&mut app, &mut at, KeyCode::Char('y')),
            [answer(Decision::Allow)]
        );
    }
}

#[test]
fn a_task_explains_when_to_approve_and_how_to_scroll() {
    for width in [40, 80] {
        let mut app = open(width, &"step\n".repeat(15), START);
        let mut at = Instant::now();
        let first = screen(&app);
        let hint = "Чтобы разрешить, долистайте до конца";
        assert!(first.contains(hint), "{first}");
        assert!(first.contains("PgDn/PgUp"), "{first}");
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        let last = screen(&app);
        assert!(!last.contains(hint), "{last}");
        assert!(last.contains("Esc - нет"), "{last}");
    }
}

#[test]
fn a_three_hundred_character_task_fits_one_page_at_eighty_columns() {
    let mut app = open(80, &format!("{}TAIL", "x".repeat(296)), START);
    let shown = screen(&app);
    assert!(shown.contains("TAIL") && !shown.contains("PgDn"), "{shown}");
    let yes = press(&mut app, &mut Instant::now(), KeyCode::Char('y'));
    assert_eq!(yes, [answer(Decision::Allow)]);
}

#[test]
fn two_thousand_characters_take_three_pages_at_eighty_columns() {
    let mut app = open(80, &format!("{}TAIL", "x".repeat(1996)), START);
    let mut at = Instant::now();
    for _ in 0..2 {
        assert!(!screen(&app).contains("TAIL"));
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    }
    assert!(screen(&app).contains("TAIL"));
    let yes = press(&mut app, &mut at, KeyCode::Char('y'));
    assert_eq!(yes, [answer(Decision::Allow)]);
}

#[test]
fn a_task_can_be_read_and_approved_in_ten_rows() {
    for sandboxed in [true, false] {
        let agent = Some(AgentQuestion::Start { sandboxed });
        let mut app = open(40, "first\nsecond\nlast step", agent);
        app.handle(AppInput::Resize(40, 10));
        let mut at = Instant::now();
        let first = screen(&app);
        assert!(first.contains("PgDn/PgUp"), "{first}");
        assert!(
            first.contains("Чтобы разрешить, долистайте до конца"),
            "{first}"
        );
        assert!(press(&mut app, &mut at, KeyCode::Char('a')).is_empty());
        for _ in 0..3 {
            if screen(&app).contains("last step") {
                break;
            }
            assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        }
        assert!(screen(&app).contains("last step"));
        let yes = press(&mut app, &mut at, KeyCode::Char('a'));
        assert_eq!(yes, [answer(Decision::AllowAlways)]);
    }
}

#[test]
fn a_paste_notice_leaves_room_to_read_the_task_in_ten_rows() {
    let agent = Some(AgentQuestion::Start { sandboxed: false });
    let mut app = open(40, "first\nlast step", agent);
    app.handle(AppInput::Resize(40, 10));
    app.handle(AppInput::Paste("some text".into()));
    let first = screen(&app);
    assert!(first.contains("текст не принят"), "{first}");
    assert!(
        first.contains("до конца") && first.contains("PgDn"),
        "{first}"
    );
    let mut at = Instant::now();
    for _ in 0..2 {
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    }
    assert!(screen(&app).contains("last step"));
}

#[test]
fn task_tabs_have_a_visible_mark_that_counts_towards_the_width() {
    let task = format!("a\tb\n{}\tZ", "x".repeat(39));
    let shown = screen(&open(40, &task, START));
    assert!(shown.contains("a⇥b"), "{shown}");
    assert!(shown.contains("x⇥\nZ"), "{shown}");
}

#[test]
fn task_rows_are_built_once_for_each_width_and_theme() {
    let mut rows = preview::PromptRows::default();
    let plain = Theme {
        no_color: true,
        ..Theme::default()
    };
    let mut builds = 0;
    for (width, theme) in [(80, Theme::default()), (40, Theme::default()), (40, plain)] {
        for _ in 0..3 {
            let lines = rows.get(width, theme, || {
                builds += 1;
                vec![Line::from("task")]
            });
            assert_eq!(lines.len(), 1);
        }
    }
    assert_eq!(builds, 3);
}

#[test]
fn page_down_shows_the_end_of_a_single_line_task_before_approval() {
    let task = format!("{}TAIL", "x".repeat(996));
    for (key, decision) in [('y', Decision::Allow), ('a', Decision::AllowAlways)] {
        let mut app = open(80, &task, START);
        let mut at = Instant::now();
        let first = screen(&app);
        assert!(first.contains("PgDn") && !first.contains("TAIL"), "{first}");
        assert!(press(&mut app, &mut at, KeyCode::Char(key)).is_empty());
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        let last = screen(&app);
        assert!(last.contains("TAIL"), "{last}");
        assert!(press(&mut app, &mut at, KeyCode::PageUp).is_empty());
        assert!(!screen(&app).contains("TAIL"));
        assert_eq!(
            press(&mut app, &mut at, KeyCode::Char(key)),
            [answer(decision)]
        );
    }
}

#[test]
fn an_ask_rule_task_scrolls_with_the_wheel_at_forty_columns() {
    let task = format!("{}TAIL", "я".repeat(796));
    let mut app = open(40, &task, None);
    let mut at = Instant::now();
    let first = screen(&app);
    assert!(
        first.contains("PgDn") && first.contains("Нет (n)"),
        "{first}"
    );
    assert!(press(&mut app, &mut at, KeyCode::Char('1')).is_empty());
    let down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 3,
        row: 3,
        modifiers: KeyModifiers::NONE,
    };
    for _ in 0..10 {
        app.handle(AppInput::Mouse(down, at));
        if screen(&app).contains("TAIL") {
            break;
        }
    }
    assert!(screen(&app).contains("TAIL"));
    assert_eq!(
        press(&mut app, &mut at, KeyCode::Char('y')),
        [answer(Decision::Allow)]
    );
}

#[test]
fn a_wider_window_counts_the_rewrapped_task_from_the_start() {
    let mut app = open(40, &format!("{}TAIL", "x".repeat(996)), START);
    let mut at = Instant::now();
    screen(&app);
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    app.handle(AppInput::Resize(80, 24));
    assert!(!screen(&app).contains("TAIL"));
    assert!(press(&mut app, &mut at, KeyCode::Down).is_empty());
    assert!(press(&mut app, &mut at, KeyCode::Enter).is_empty());
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).contains("TAIL"));
    assert_eq!(
        press(&mut app, &mut at, KeyCode::Enter),
        [answer(Decision::Allow)]
    );
}

#[test]
fn either_refusal_key_works_on_the_first_page() {
    for height in [24, 8] {
        for code in [KeyCode::Char('n'), KeyCode::Esc] {
            let mut app = open(40, &"step\n".repeat(60), START);
            app.handle(AppInput::Resize(40, height));
            let mut at = Instant::now();
            let shown = screen(&app);
            if height == 8 {
                assert!(shown.contains("Увеличьте высоту окна"), "{shown}");
                assert!(!shown.contains("PgDn"), "{shown}");
            } else {
                assert!(shown.contains("PgDn"), "{shown}");
            }
            assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
            let denied = answer(Decision::Deny { comment: None });
            assert_eq!(press(&mut app, &mut at, code), [denied]);
        }
    }
}

#[test]
fn an_agent_approval_requires_a_complete_frame_through_the_answer_delay() {
    let mut app = open(80, "Read files", START);
    let at = Instant::now();
    screen(&app);
    app.handle(AppInput::Tick(at));
    let key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    let at = at + ANSWER_DELAY;
    app.handle(AppInput::Key(key, at));
    assert!(app.approval.as_ref().unwrap().pending.is_some());
    app.handle(AppInput::Resize(80, 8));
    screen(&app);
    assert!(app.handle(AppInput::Tick(at + BURST_GAP)).is_empty());
    assert!(app.approval.as_ref().unwrap().pending.is_none());
}

#[test]
fn a_short_task_is_between_the_title_and_the_choices() {
    let mut app = open(40, "Read files", START);
    let shown = screen(&app);
    assert!(
        shown.contains("research: files\nRead files\n  1. Да (y)"),
        "{shown}"
    );
    assert!(!shown.contains("PgDn"));
    let allowed = answer(Decision::Allow);
    assert_eq!(
        press(&mut app, &mut Instant::now(), KeyCode::Char('y')),
        [allowed]
    );
}

/// A paste that the terminal types as keys (no paste marks) is refused with the hint of a marked
/// paste while the end of the command is not on screen, and decides nothing.
#[test]
fn a_burst_before_the_end_of_a_command_shows_the_paste_hint_and_decides_nothing() {
    let mut app = command(80, format!("{}echo TAIL", "echo step\n".repeat(30)));
    let first = screen(&app);
    assert!(!first.contains("TAIL"), "{first}");
    let mut at = Instant::now();
    app.handle(AppInput::Tick(at));
    at += ANSWER_DELAY + BURST_GAP;
    // The first key is read on its own, the rest follow at once, as a paste does.
    let keys = [
        KeyCode::PageUp,
        KeyCode::Char('n'),
        KeyCode::Esc,
        KeyCode::Enter,
        KeyCode::Char('y'),
    ];
    let mut effects = Vec::new();
    for code in keys {
        at += Duration::from_millis(1);
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        effects.extend(app.handle(AppInput::Key(key, at)));
        assert!(app.approval.is_some(), "{code:?} closed the question");
    }
    assert!(effects.is_empty(), "{effects:?}");
    let prompt = app.approval.as_ref().unwrap();
    assert!(prompt.text_refused, "the burst was not refused");
    assert!(prompt.pending.is_none());
    let shown = screen(&app);
    assert!(
        shown.contains("текст не принят · сначала долистайте команду до конца (PgDn)"),
        "{shown}"
    );
    // Nothing is decided after the quiet gap either.
    assert!(app.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
    assert!(app.approval.is_some());
}

/// An approving key approves nothing while the end of the command is not on screen: it only says
/// to scroll the command to its end.
#[test]
fn an_approving_key_before_the_end_of_a_command_shows_the_hint() {
    let mut app = command(80, format!("{}echo TAIL", "echo step\n".repeat(30)));
    let mut at = Instant::now();
    let first = screen(&app);
    assert!(!first.contains("TAIL"), "{first}");
    assert!(!first.contains("долистайте"), "{first}");
    assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
    let shown = screen(&app);
    assert!(
        shown.contains("сначала долистайте команду до конца (PgDn)"),
        "{shown}"
    );
    assert!(app.approval.as_ref().unwrap().pending.is_none());
    // Nothing is approved after the quiet gap either.
    assert!(app.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
    assert!(app.approval.is_some());
}

/// A refusal needs no reading of the end of the command: Esc and n are taken from the first page,
/// after the same delay as with the whole command in sight.
#[test]
fn a_refusal_before_the_end_of_a_command_is_taken() {
    for code in [KeyCode::Char('n'), KeyCode::Esc] {
        let mut app = command(80, format!("{}echo TAIL", "echo step\n".repeat(30)));
        let mut at = Instant::now();
        let shown = screen(&app);
        assert!(!shown.contains("TAIL"), "{shown}");
        let denied = answer(Decision::Deny { comment: None });
        assert_eq!(press(&mut app, &mut at, code), [denied]);
        assert!(app.approval.is_none());
    }
}

/// A clipped question with an open comment field only closes it on Esc: the field answers nothing
/// and takes no text while the end of the command is out of sight.
#[test]
fn esc_in_a_clipped_question_only_closes_the_comment() {
    let mut app = command(80, "echo first\necho last".into());
    let mut at = Instant::now();
    let shown = screen(&app);
    assert!(shown.contains("echo last"), "{shown}");
    app.handle(AppInput::Tick(at));
    at += ANSWER_DELAY + BURST_GAP;
    // The whole command is in sight: Tab opens the comment field.
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    assert!(app.handle(AppInput::Key(tab, at)).is_empty());
    assert_eq!(app.approval.as_ref().unwrap().comment.as_deref(), Some(""));
    // The question is clipped now (as after a resize): a burst types nothing into the field.
    app.approval.as_ref().unwrap().on_screen.set(false);
    let up = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
    assert!(app.handle(AppInput::Key(up, at + ANSWER_DELAY)).is_empty());
    let typed = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE);
    let burst = at + ANSWER_DELAY + Duration::from_millis(1);
    assert!(app.handle(AppInput::Key(typed, burst)).is_empty());
    assert_eq!(app.approval.as_ref().unwrap().comment.as_deref(), Some(""));
    // Esc closes the field and refuses nothing (the key after a burst is a burst itself).
    let up = KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE);
    assert!(
        app.handle(AppInput::Key(up, burst + ANSWER_DELAY))
            .is_empty()
    );
    let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    let late = burst + ANSWER_DELAY * 2;
    assert!(app.handle(AppInput::Key(esc, late)).is_empty());
    assert!(app.approval.as_ref().unwrap().comment.is_none());
    assert!(app.approval.as_ref().unwrap().pending.is_none());
    assert!(app.handle(AppInput::Tick(late + ANSWER_DELAY)).is_empty());
    assert!(app.approval.is_some());
}
