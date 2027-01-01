use crossterm::event::{MouseEvent, MouseEventKind};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{Event, Op, ToolKind};
use ratatui::{Terminal, backend::TestBackend};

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
    let ignored = [KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Tab];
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

fn unread_command() -> App {
    let app = command(80, format!("{}echo TAIL", "echo step\n".repeat(5)));
    assert!(!screen(&app).contains("TAIL"));
    app
}

fn dropped_key(app: &mut App, at: Instant, code: KeyCode) {
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    assert!(app.handle(AppInput::Key(key, at)).is_empty());
    let prompt = app.approval.as_ref().unwrap();
    assert!(prompt.pending.is_none());
    assert!(prompt.comment.is_none());
    assert!(prompt.selected.is_none());
}

#[test]
fn answer_keys_and_unmarked_text_only_show_a_scroll_hint() {
    let hint = "сначала долистайте команду до конца (PgDn)";
    let at = Instant::now();
    for code in [
        KeyCode::Char('y'),
        KeyCode::Char('n'),
        KeyCode::Esc,
        KeyCode::Tab,
        KeyCode::Enter,
    ] {
        let mut app = unread_command();
        dropped_key(&mut app, at, code);
        let shown = screen(&app);
        assert!(shown.lines().any(|line| line == hint), "{code:?}: {shown}");
        assert!(app.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
    }
    let mut app = unread_command();
    for c in "yn".chars() {
        dropped_key(&mut app, at, KeyCode::Char(c));
    }
    let shown = screen(&app);
    assert!(
        shown.contains(&format!("текст не принят · {hint}")),
        "{shown}"
    );
    assert!(app.handle(AppInput::Tick(at + ANSWER_DELAY)).is_empty());
}

#[test]
fn an_unmarked_path_offers_escape_before_scrolling() {
    let mut app = unread_command();
    let mut at = Instant::now();
    let first = screen(&app);
    let (body, _) = first.split_once("↑↓ и Enter").unwrap();
    for c in "src/main.rs".chars() {
        dropped_key(&mut app, at, KeyCode::Char(c));
    }
    let blocked = screen(&app);
    let hint = blocked.strip_prefix(body).unwrap().lines().next().unwrap();
    assert!(hint.contains("Esc") && !hint.contains("PgDn"), "{blocked}");
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).starts_with(&format!("{body}{hint}\n")));
    assert!(press(&mut app, &mut at, KeyCode::Esc).is_empty());
    let scroll = screen(&app);
    let hint = scroll.strip_prefix(body).unwrap().lines().next().unwrap();
    assert!(hint.contains("PgDn") && !hint.contains("Esc"), "{scroll}");
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).contains("TAIL"));
}

#[test]
fn a_long_command_suggests_a_taller_window_until_scrolling_fits() {
    for (height, reason) in [(13, None), (15, Some("нужна сеть"))] {
        let mut app = command(80, "echo first\necho next\necho last".into());
        app.approval.as_mut().unwrap().reason = reason.map(str::to_owned);
        app.handle(AppInput::Resize(80, height));
        let low = screen(&app);
        assert!(low.contains(text::TASK_TOO_LOW), "{low}");
        assert!(!low.contains("PgDn"), "{low}");

        app.handle(AppInput::Resize(80, height + 1));
        let first = screen(&app);
        assert!(first.contains("echo first"), "{first}");
        assert!(first.contains("PgDn"), "{first}");
        assert!(!first.contains("Увеличьте высоту окна"), "{first}");
        let mut at = Instant::now();
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        assert!(screen(&app).contains("echo next"));
    }
}

#[test]
fn a_low_window_keeps_the_command_height_hint_after_key_presses() {
    for height in [1, 2, 4, 13] {
        let mut app = command(80, "echo first\necho next\necho last".into());
        app.handle(AppInput::Resize(80, height));
        screen(&app);
        let mut at = Instant::now();
        for code in [
            KeyCode::PageDown,
            KeyCode::Char('y'),
            KeyCode::Char('a'),
            KeyCode::Tab,
            KeyCode::Enter,
        ] {
            assert!(press(&mut app, &mut at, code).is_empty());
            let prompt = app.approval.as_ref().unwrap();
            assert!(prompt.pending.is_none() && prompt.comment.is_none());
            assert_eq!(prompt.scroll.seen.get(), 0);
            let shown = screen(&app);
            assert!(shown.contains(text::TASK_TOO_LOW), "{code:?}: {shown}");
        }
    }
}

fn low_command(summary: &str) -> App {
    let mut app = command(80, summary.into());
    app.approval.as_mut().unwrap().reason = Some("нужна сеть".into());
    app.handle(AppInput::Resize(80, 13));
    app
}

#[test]
fn a_short_command_keeps_the_reason_beside_the_height_hint() {
    let mut app = low_command("echo short");
    let mut at = Instant::now();
    for height in [13, 15] {
        if height == 15 {
            app.approval.as_mut().unwrap().reason =
                Some(format!("нужна сеть {}для проверки", "слово ".repeat(12)));
        }
        app.handle(AppInput::Resize(80, height));
        let low = screen(&app);
        assert!(
            low.contains("echo short") && low.contains("нужна сеть"),
            "{low}"
        );
        if height == 15 {
            assert!(low.contains("проверки"), "{low}");
        }
        assert!(low.contains("Увеличьте высоту окна. Esc — отказ"), "{low}");
        assert!(!low.contains("PgDn"), "{low}");
        for code in [KeyCode::Char('y'), KeyCode::Tab] {
            assert!(press(&mut app, &mut at, code).is_empty());
            let prompt = app.approval.as_ref().unwrap();
            assert!(prompt.pending.is_none() && prompt.comment.is_none());
            assert_eq!(prompt.scroll.seen.get(), 0);
        }
    }
    app.handle(AppInput::Resize(80, 24));
    let full = screen(&app);
    assert!(full.contains("↑↓ и Enter") && !full.contains("Увеличьте высоту окна"));
    dropped_key(&mut app, at, KeyCode::Char('y'));
    assert_eq!(
        press(&mut app, &mut at, KeyCode::Char('y')),
        [answer(Decision::Allow)]
    );
}

#[test]
fn either_refusal_key_works_in_a_low_command_window() {
    for summary in ["echo short", "echo first\necho next\necho last"] {
        for code in [KeyCode::Char('n'), KeyCode::Char('т'), KeyCode::Esc] {
            let mut app = low_command(summary);
            screen(&app);
            let fx = press(&mut app, &mut Instant::now(), code);
            assert_eq!(fx, [answer(Decision::Deny { comment: None })], "{code:?}");
            assert!(app.approval.is_none());
        }
    }
}

#[test]
fn a_low_window_waits_for_a_separate_refusal_key() {
    use crate::app::{ANSWER_GAP, LETTER_GAP};

    let start = Instant::now();
    for (code, gap) in [(KeyCode::Char('n'), LETTER_GAP), (KeyCode::Esc, ANSWER_GAP)] {
        let mut app = low_command("echo short");
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        dropped_key(&mut app, start, code);
        screen(&app);
        app.handle(AppInput::Tick(start));
        dropped_key(&mut app, start + ANSWER_DELAY - BURST_GAP, code);
        let at = start + ANSWER_DELAY * 2;
        assert!(app.handle(AppInput::Key(key, at)).is_empty());
        assert!(app.handle(AppInput::Tick(at + gap - BURST_GAP)).is_empty());
        assert!(app.approval.as_ref().unwrap().pending.is_some());
        assert!(app.handle(AppInput::Paste("draft".into())).is_empty());
        assert!(app.handle(AppInput::Tick(at + gap)).is_empty());
        let next = at + ANSWER_DELAY;
        assert!(app.handle(AppInput::Key(key, next)).is_empty());
        dropped_key(&mut app, next + BURST_GAP, KeyCode::Char('n'));
        assert!(app.handle(AppInput::Tick(next + ANSWER_DELAY)).is_empty());
    }
}

#[test]
fn a_low_window_cancels_a_pending_yes_on_the_next_tick() {
    for code in [KeyCode::Char('y'), KeyCode::Char('a')] {
        let mut app = low_command("echo short");
        app.approval.as_mut().unwrap().always = Some("echo".into());
        app.handle(AppInput::Resize(80, 24));
        screen(&app);
        let start = Instant::now();
        app.handle(AppInput::Tick(start));
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        assert!(
            app.handle(AppInput::Key(key, start + ANSWER_DELAY))
                .is_empty()
        );
        assert!(app.approval.as_ref().unwrap().pending.is_some());
        app.handle(AppInput::Resize(80, 13));
        screen(&app);
        let mut at = start + ANSWER_DELAY * 2;
        assert!(app.handle(AppInput::Tick(at)).is_empty());
        assert!(press(&mut app, &mut at, code).is_empty());
        assert!(app.approval.as_ref().unwrap().pending.is_none());
    }
}

#[test]
fn a_low_window_leaves_the_comment_and_other_commands_alone() {
    let mut app = low_command("echo short");
    let mut at = Instant::now();
    app.handle(AppInput::Resize(80, 24));
    screen(&app);
    assert!(press(&mut app, &mut at, KeyCode::Tab).is_empty());
    app.handle(AppInput::Resize(80, 13));
    let field = screen(&app);
    assert!(
        field.lines().any(|line| line == text::COMMAND_TOO_LOW),
        "{field}"
    );
    assert!(press(&mut app, &mut at, KeyCode::Char('n')).is_empty());
    assert_eq!(app.approval.as_ref().unwrap().comment.as_deref(), Some(""));
    assert!(press(&mut app, &mut at, KeyCode::Esc).is_empty());
    assert!(app.approval.as_ref().unwrap().comment.is_none());
    assert!(screen(&app).contains(text::TASK_TOO_LOW));

    assert!(press(&mut app, &mut at, KeyCode::Char('/')).is_empty());
    let slash = screen(&app);
    assert!(
        slash.lines().any(|line| line == text::COMMAND_TOO_LOW),
        "{slash}"
    );
    assert!(press(&mut app, &mut at, KeyCode::Esc).is_empty());
    assert!(screen(&app).contains(text::TASK_TOO_LOW));

    let mut app = low_command("echo short");
    app.approval.as_mut().unwrap().kind = ApprovalKind::Tool;
    assert!(!screen(&app).contains("Увеличьте высоту окна"));
    assert!(press(&mut app, &mut at, KeyCode::Char('n')).is_empty());
}

#[test]
fn a_clipped_command_stays_on_the_first_page() {
    let mut app = command(80, format!("{}echo TAIL", "echo step\n".repeat(7)));
    let mut at = Instant::now();
    app.handle(AppInput::Resize(80, 4));
    screen(&app);
    for _ in 0..2 {
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    }
    app.handle(AppInput::Resize(80, 24));
    assert!(!screen(&app).contains("TAIL"));
    assert_eq!(app.approval.as_ref().unwrap().scroll.window.get().0, 0);
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(app.approval.as_ref().unwrap().scroll.window.get().0 > 0);
}

#[test]
fn the_last_page_keeps_the_legend_even_if_earlier_rows_were_skipped() {
    let mut app = command(80, format!("{}echo TAIL", "echo step\n".repeat(7)));
    let at = Instant::now();
    crate::terminal::live_rows(&app, 24);
    let scroll = &app.approval.as_ref().unwrap().scroll;
    let (_, _, total) = scroll.window.get();
    scroll.first.set(total - 1);
    assert!(screen(&app).contains("TAIL"));
    assert!(!app.approval.as_ref().unwrap().on_screen.get());
    dropped_key(&mut app, at, KeyCode::Char('y'));
    let last = screen(&app);
    assert!(last.contains("↑↓ и Enter") && !last.contains("долистайте"));
}

#[test]
fn a_key_before_the_first_frame_of_a_short_command_leaves_the_legend() {
    let mut app = command(80, "echo short".into());
    dropped_key(&mut app, Instant::now(), KeyCode::Char('y'));
    let first = screen(&app);
    assert!(first.contains("↑↓ и Enter") && !first.contains("долистайте"));
}

#[test]
fn a_clipped_comment_keeps_its_text_and_replaces_only_the_key_line() {
    let mut app = command(80, "x".repeat(159));
    let mut at = Instant::now();
    screen(&app);
    assert!(press(&mut app, &mut at, KeyCode::Tab).is_empty());
    assert!(press(&mut app, &mut at, KeyCode::Char('a')).is_empty());
    app.handle(AppInput::Resize(40, 22));
    let before = screen(&app);
    let (body, _) = before.split_once("Enter - отказать").unwrap();
    assert!(body.contains("Пояснение: a▏"));
    assert!(press(&mut app, &mut at, KeyCode::Char('b')).is_empty());
    let after = screen(&app);
    assert!(after.starts_with(&format!("{body}сначала листайте: PgDn\n")));
    assert!(!after.contains("Enter - отказать"));
    assert!(press(&mut app, &mut at, KeyCode::Backspace).is_empty());
    assert!(screen(&app).contains("Пояснение: ▏"));
    assert!(press(&mut app, &mut at, KeyCode::Esc).is_empty());
    let prompt = app.approval.as_ref().unwrap();
    assert!(prompt.comment.is_none());
    assert!(prompt.pending.is_none());
}

#[test]
fn the_last_page_restores_the_legend_and_the_usual_answer_delay() {
    let mut app = unread_command();
    let mut at = Instant::now();
    dropped_key(&mut app, at, KeyCode::Char('y'));
    assert!(screen(&app).contains("долистайте"));
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    let last = screen(&app);
    assert!(
        last.contains("TAIL") && last.contains("↑↓ и Enter"),
        "{last}"
    );
    assert!(!last.contains("долистайте"));
    at += ANSWER_DELAY;
    let yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    assert!(app.handle(AppInput::Key(yes, at)).is_empty());
    assert!(app.approval.as_ref().unwrap().pending.is_some());
    assert!(app.handle(AppInput::Tick(at + BURST_GAP)).is_empty());
    assert_eq!(
        app.handle(AppInput::Tick(at + crate::app::LETTER_GAP)),
        [answer(Decision::Allow)]
    );
}

#[test]
fn a_scroll_hint_replaces_only_the_wrapped_legend() {
    for (width, height, hint) in [
        (30, 22, "PgDn до конца"),
        (50, 22, "сначала листайте: PgDn"),
        (80, 24, "сначала долистайте команду до конца (PgDn)"),
    ] {
        let mut app = command(width, "echo step\n".repeat(30));
        app.handle(AppInput::Resize(width, height));
        let before = screen(&app);
        let (body, _) = before.split_once("↑↓ и Enter").unwrap();
        assert!(body.contains("echo step") && body.contains("строки "));
        let mut at = Instant::now();
        dropped_key(&mut app, at, KeyCode::Char('y'));
        let after = screen(&app);
        let (same_rows, rest) = after.split_once(hint).unwrap();
        assert_eq!(same_rows, body);
        assert!(!after.contains("↑↓ и Enter"));
        if width == 30 {
            assert!(rest.starts_with("\n\n"), "{after}");
        }
        dropped_key(&mut app, at, KeyCode::Char('x'));
        let burst = screen(&app);
        let (same_rows, rest) = burst.split_once("текст не принят · ").unwrap();
        assert_eq!(same_rows, body);
        assert!(rest.replace('\n', "").starts_with(hint), "{burst}");
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        let next = screen(&app);
        assert!(
            next.contains("↑↓ и Enter") && !next.contains(hint),
            "{next}"
        );
    }
}

fn wheel_down() -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 3,
        row: 3,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn the_wheel_clears_the_hint_even_before_the_last_page() {
    let mut app = command(80, "echo step\n".repeat(30));
    screen(&app);
    let at = Instant::now();
    dropped_key(&mut app, at, KeyCode::Tab);
    assert!(screen(&app).contains("долистайте"));
    app.handle(AppInput::Mouse(wheel_down(), at));
    let next = screen(&app);
    assert!(next.contains("↑↓ и Enter") && !next.contains("долистайте"));
    assert!(!app.approval.as_ref().unwrap().on_screen.get());
}

#[test]
fn widening_after_a_dropped_key_keeps_the_command_unread() {
    // On main two rows have been seen. At 80 columns the command takes three,
    // and the shorter window shows only the first. Neither y can approve.
    let mut app = command(30, "x".repeat(159));
    app.handle(AppInput::Resize(30, 22));
    assert!(screen(&app).contains("строки 1-2"));
    let mut at = Instant::now();
    assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
    assert_eq!(app.approval.as_ref().unwrap().scroll.seen.get(), 2);
    app.handle(AppInput::Resize(80, 18));
    assert!(screen(&app).contains("строки 1-1 из 3"));
    assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
    let prompt = app.approval.as_ref().unwrap();
    assert!(!prompt.on_screen.get());
    assert!(prompt.pending.is_none());
}

#[test]
fn widening_restarts_the_command_at_the_first_page() {
    let mut app = command(30, format!("{}TAIL", "x".repeat(155)));
    let mut at = Instant::now();
    app.handle(AppInput::Resize(30, 22));
    assert!(screen(&app).contains("строки 1-2"));
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).contains("строки 2-3"));

    app.handle(AppInput::Resize(80, 18));
    let first = screen(&app);
    assert!(!first.contains("TAIL"));
    assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
    assert!(first.contains("строки 1-1 из 3"));
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).contains("строки 2-2 из 3"));
    assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).contains("TAIL"));
    assert_eq!(
        press(&mut app, &mut at, KeyCode::Char('y')),
        [answer(Decision::Allow)]
    );
}

#[test]
fn scrolling_during_resize_keeps_the_first_command_page() {
    let down = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
    let now = Instant::now();
    for input in [AppInput::Key(down, now), AppInput::Mouse(wheel_down(), now)] {
        let mut app = command(40, format!("{}TAIL", "x".repeat(155)));
        screen(&app);
        app.handle(AppInput::Resize(80, 18));
        crate::terminal::live_rows(&app, 18);
        assert!(app.handle(input).is_empty());
        assert!(screen(&app).contains("строки 1-1 из 3"));

        let mut at = now;
        for _ in 0..2 {
            assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        }
        assert!(screen(&app).contains("TAIL"));
        assert_eq!(
            press(&mut app, &mut at, KeyCode::Char('y')),
            [answer(Decision::Allow)]
        );
    }
}

#[test]
fn resizing_during_slash_input_restarts_the_command() {
    let mut app = command(80, "x".repeat(159));
    let mut at = Instant::now();
    app.handle(AppInput::Resize(80, 18));
    screen(&app);
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).contains("строки 2-2 из 3"));
    dropped_key(&mut app, at, KeyCode::Char('/'));
    app.handle(AppInput::Resize(79, 18));
    crate::terminal::live_rows(&app, 18);
    assert!(app.approval.as_ref().unwrap().slash_input);
    assert!(screen(&app).contains("строки 1-1 из 3"));
    assert!(press(&mut app, &mut at, KeyCode::Esc).is_empty());
    let prompt = app.approval.as_ref().unwrap();
    assert!(!prompt.slash_input);
    assert_eq!(prompt.scroll.seen.get(), 1);
    assert!(screen(&app).contains("строки 1-1 из 3"));
}

#[test]
fn narrowing_restarts_even_a_fully_read_command() {
    for width in [40, 79] {
        let mut app = command(80, "x".repeat(159));
        let mut at = Instant::now();
        app.handle(AppInput::Resize(80, 18));
        assert!(screen(&app).contains("строки 1-1 из 3"));
        for _ in 0..2 {
            assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        }
        assert!(app.approval.as_ref().unwrap().on_screen.get());
        at += ANSWER_DELAY;
        app.handle(AppInput::Resize(width, 18));
        crate::terminal::live_rows(&app, 18);
        dropped_key(&mut app, at, KeyCode::Char('y'));
        assert!(!app.approval.as_ref().unwrap().on_screen.get());
        assert!(screen(&app).contains("строки 1-1"));
        assert_eq!(app.approval.as_ref().unwrap().scroll.seen.get(), 1);
        assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
    }
}

#[test]
fn a_height_change_keeps_the_page_and_a_wider_frame_can_show_the_whole_command() {
    let mut app = command(30, "x".repeat(159));
    let mut at = Instant::now();
    app.handle(AppInput::Resize(30, 22));
    screen(&app);
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    app.handle(AppInput::Resize(30, 24));
    assert!(screen(&app).contains("строки 2-4"));
    app.handle(AppInput::Resize(80, 4));
    screen(&app);
    assert!(!app.approval.as_ref().unwrap().on_screen.get());
    app.handle(AppInput::Resize(80, 18));
    assert!(screen(&app).contains("строки 1-1 из 3"));
    assert!(press(&mut app, &mut at, KeyCode::Char('y')).is_empty());
    app.handle(AppInput::Resize(100, 24));
    assert!(!screen(&app).contains("строки "));
    assert_eq!(
        press(&mut app, &mut at, KeyCode::Char('y')),
        [answer(Decision::Allow)]
    );
}

#[test]
fn a_clipped_burst_leaves_both_navigation_keys_effective() {
    // On main PgDn consumes the burst tail. Then j selects Yes and Down selects No.
    let mut app = unread_command();
    let mut at = Instant::now();
    for _ in 0..2 {
        dropped_key(&mut app, at, KeyCode::Char('x'));
    }
    assert!(screen(&app).contains("текст не принят"));
    assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
    assert!(screen(&app).contains("TAIL"));
    assert!(press(&mut app, &mut at, KeyCode::Char('j')).is_empty());
    assert_eq!(app.approval.as_ref().unwrap().selected, Some(0));
    assert!(press(&mut app, &mut at, KeyCode::Down).is_empty());
    assert_eq!(app.approval.as_ref().unwrap().selected, Some(1));
    assert_eq!(
        press(&mut app, &mut at, KeyCode::Enter),
        [answer(Decision::Deny { comment: None })]
    );
}

#[test]
fn a_hidden_frame_cancels_a_pending_answer_only_if_ticked_while_hidden() {
    // On main drawing alone never takes a pending decision. A tick checks the
    // most recent frame, so the same y survives only without the hidden tick.
    for tick_hidden in [false, true] {
        let mut app = unread_command();
        let mut at = Instant::now();
        dropped_key(&mut app, at, KeyCode::Char('y'));
        assert!(screen(&app).contains("долистайте"));
        app.handle(AppInput::Resize(80, 4));
        screen(&app);
        app.handle(AppInput::Resize(80, 24));
        assert!(!screen(&app).contains("TAIL"));
        assert!(app.approval.as_ref().unwrap().pending.is_none());
        assert!(press(&mut app, &mut at, KeyCode::PageDown).is_empty());
        at += ANSWER_DELAY;
        let yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
        assert!(app.handle(AppInput::Key(yes, at)).is_empty());
        assert!(app.approval.as_ref().unwrap().pending.is_some());
        app.handle(AppInput::Resize(80, 4));
        screen(&app);
        assert!(!app.approval.as_ref().unwrap().on_screen.get());
        if tick_hidden {
            assert!(app.handle(AppInput::Tick(at + BURST_GAP)).is_empty());
        }
        app.handle(AppInput::Resize(80, 24));
        screen(&app);
        assert_eq!(
            app.approval.as_ref().unwrap().pending.is_some(),
            !tick_hidden
        );
        let effects = app.handle(AppInput::Tick(at + ANSWER_DELAY));
        if tick_hidden {
            assert!(effects.is_empty());
        } else {
            assert_eq!(effects, [answer(Decision::Allow)]);
        }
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
        let lines = prompt.window(width, Theme::default(), 6, low.paste_guard.dialog_burst);
        assert!(lines[0].to_string().contains("Увеличьте высоту окна"));
        assert_eq!(lines.last().unwrap().to_string(), hint);
    }
}

#[test]
fn an_unread_agent_task_warns_before_skipping_tab_after_a_burst() {
    let mut app = open(40, &"step\n".repeat(30), START);
    screen(&app);
    let mut at = Instant::now();
    app.handle(AppInput::Tick(at));
    at += ANSWER_DELAY;
    for c in ['x', 'y'] {
        let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        assert!(app.handle(AppInput::Key(key, at)).is_empty());
    }
    assert!(screen(&app).contains("текст не принят · n, Tab со 2-го раза"));
    assert!(press(&mut app, &mut at, KeyCode::Tab).is_empty());
    assert!(screen(&app).contains("повторите n или Tab"));
    assert!(app.approval.as_ref().unwrap().comment.is_none());
    assert!(press(&mut app, &mut at, KeyCode::Tab).is_empty());
    assert_eq!(app.approval.as_ref().unwrap().comment.as_deref(), Some(""));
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
    for _ in 0..10 {
        app.handle(AppInput::Mouse(wheel_down(), at));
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
    let scroll = &app.approval.as_ref().unwrap().scroll;
    assert_eq!(scroll.window.get().0, 0);
    assert_eq!(scroll.seen.get(), scroll.window.get().1);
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
