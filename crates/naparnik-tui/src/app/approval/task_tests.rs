use crossterm::event::{MouseEvent, MouseEventKind};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Op, ToolKind};
use ratatui::{Terminal, backend::TestBackend};

use super::*;
use crate::app::{ANSWER_DELAY, App, AppEffect, AppInput, AppOptions, BURST_GAP, draw};

fn open(width: u16, task: &str, agent: Option<AgentQuestion>) -> App {
    let mut app = App::new(AppOptions {
        width,
        height: 24,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    app.set_adaptive_screen(true);
    app.handle(AppInput::Engine(Event::TurnStarted));
    app.handle(AppInput::Engine(Event::ToolCallStarted {
        call_id: "c1".into(),
        name: "run_agent".into(),
        summary: "research: files".into(),
        kind: ToolKind::Client,
    }));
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
    *at += BURST_GAP;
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

#[test]
fn page_down_shows_the_end_of_a_single_line_task_before_approval() {
    let task = format!("{}TAIL", "x".repeat(296));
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
    let task = format!("{}TAIL", "я".repeat(296));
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
    let mut app = open(40, &format!("{}TAIL", "x".repeat(296)), START);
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
            assert!(screen(&app).contains("PgDn"));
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
