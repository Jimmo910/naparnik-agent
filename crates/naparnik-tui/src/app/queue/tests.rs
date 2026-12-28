use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::protocol::{ApprovalKind, Event, Op};
use naparnik_core::queue::{MessageQueue, Queued};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use crate::app::{App, AppEffect, AppInput, AppOptions, draw};
use crate::host::HostRequest;

/// An app in a running turn, and the engine's end of its queue.
fn busy() -> (App, MessageQueue) {
    let mut app = App::new(AppOptions {
        width: 60,
        height: 20,
        no_color: true,
        mode: PermissionMode::Ask,
        trusted: true,
    });
    let queue = MessageQueue::default();
    app.set_queue(queue.clone());
    begin(&mut app, "вопрос");
    (app, queue)
}

fn event(app: &mut App, event: Event) -> Vec<AppEffect> {
    app.handle(AppInput::Engine(event))
}

fn begin(app: &mut App, text: &str) {
    event(app, Event::TurnStarted);
    let fx = event(app, Event::user(text.into()));
    assert!(fx.is_empty(), "the turn's own message is on the screen");
}

fn completed() -> Event {
    Event::TurnCompleted {
        last_message_uuid: None,
        denied_calls: 0,
        executed_calls: 0,
        stopped_by_user: false,
    }
}

fn key(app: &mut App, code: KeyCode) -> Vec<AppEffect> {
    app.last_key = None;
    let key = KeyEvent::new(code, KeyModifiers::NONE);
    app.handle(AppInput::Key(key, Instant::now()))
}

fn enter(app: &mut App, text: &str) -> Vec<AppEffect> {
    app.input.set_text(text);
    // Closes the completion list of a command.
    if app.input.is_popup_open() {
        key(app, KeyCode::Esc);
    }
    key(app, KeyCode::Enter)
}

fn ops(fx: &[AppEffect]) -> Vec<Op> {
    fx.iter()
        .filter_map(|e| match e {
            AppEffect::SendOp(op) => Some(op.clone()),
            _ => None,
        })
        .collect()
}

fn input(text: &str) -> Op {
    Op::UserInput { text: text.into() }
}

/// What the engine takes within a turn.
fn taken(queue: &MessageQueue) -> Vec<String> {
    let messages = queue.take_messages().into_iter();
    messages.map(|message| message.text).collect()
}

fn screen(app: &App) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(60, 12)).unwrap();
    term.draw(|f| draw(app, f)).unwrap();
    let cells = term.backend().buffer().content();
    cells
        .chunks(60)
        .map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect())
        .map(|row: String| row.trim_end().to_owned())
        .collect()
}

#[test]
fn enter_puts_the_message_above_the_field_and_the_engine_takes_it() {
    let (mut app, queue) = busy();
    assert!(enter(&mut app, "не трогай\nтесты").is_empty());
    assert!(app.input.is_empty());
    let rows = screen(&app);
    let header = rows.iter().position(|r| r == "В очереди: 1 · ↑ - править");
    let header = header.unwrap_or_else(|| panic!("{rows:#?}"));
    assert_eq!(rows[header + 1], "  › не трогай↵тесты");
    assert!(rows[header + 2].starts_with("───"), "{rows:#?}");

    let taken = taken(&queue);
    assert_eq!(taken, ["не трогай\nтесты"]);
    let fx = event(&mut app, Event::user(taken[0].clone()));
    let [AppEffect::InsertHistory(lines)] = fx.as_slice() else {
        panic!("{fx:?}");
    };
    assert_eq!(lines[1].to_string(), "› не трогай");
    assert!(!screen(&app).iter().any(|r| r.contains("В очереди")));
    assert_eq!(ops(&event(&mut app, completed())), []);
}

#[test]
fn a_large_multiline_paste_waits_for_enter_and_stays_folded_on_return() {
    let (mut app, queue) = busy();
    let paste = format!("{}\nlast", "a".repeat(3000));
    app.input.set_text("typed ");
    assert!(app.handle(AppInput::Paste(paste.clone())).is_empty());
    assert!(queue.snapshot().is_empty());
    let message = format!("typed {paste}");
    assert_eq!(app.input.expanded_text(), message);
    key(&mut app, KeyCode::Enter);
    assert!(
        screen(&app)
            .iter()
            .any(|r| r.starts_with("  › typed a") && r.ends_with('…'))
    );
    key(&mut app, KeyCode::Up);
    assert!(app.input.text().starts_with("typed [вставка "));
    assert_eq!(app.input.expanded_text(), message);
    key(&mut app, KeyCode::Enter);
    assert_eq!(taken(&queue), [message]);
}

#[test]
fn up_brings_back_the_newest_message_only_into_an_empty_field() {
    let (mut app, queue) = busy();
    enter(&mut app, "раз");
    enter(&mut app, "два");
    key(&mut app, KeyCode::Up);
    assert_eq!(app.input.text(), "два");
    key(&mut app, KeyCode::Char('!'));
    key(&mut app, KeyCode::Up);
    assert_eq!(queue.snapshot(), [Queued::Message("раз".into())]);
    enter(&mut app, "два!");
    assert_eq!(taken(&queue), ["раз", "два!"]);
}

#[test]
fn mode_changes_during_the_turn_without_entering_the_queue() {
    let (mut app, queue) = busy();
    let mode = PermissionMode::Plan;
    assert_eq!(ops(&enter(&mut app, "/mode plan")), [Op::SetMode { mode }]);
    assert_eq!(app.status.mode, mode);
    assert!(queue.snapshot().is_empty());

    assert!(ops(&enter(&mut app, "/mode")).is_empty());
    assert!(queue.snapshot().is_empty());
    enter(&mut app, "/status");
    let mode = PermissionMode::FullAuto;
    let sent = ops(&enter(&mut app, "/mode full-auto"));
    assert_eq!(sent, [Op::SetMode { mode }]);
    assert_eq!(queue.snapshot(), [Queued::Command("/status".into())]);
}

#[test]
fn what_is_left_goes_after_the_turn_in_order() {
    let (mut app, queue) = busy();
    for text in ["раз", "два", "/compact", "три"] {
        assert!(ops(&enter(&mut app, text)).is_empty(), "{text}");
    }
    assert_eq!(ops(&event(&mut app, completed())), [input("раз\n\nдва")]);
    // The rest waits for that turn.
    assert_eq!(queue.snapshot().len(), 2);
    begin(&mut app, "раз\n\nдва");
    let compact = Op::Compact {
        instruction: String::new(),
    };
    assert_eq!(ops(&event(&mut app, completed())), [compact, input("три")]);
    assert!(queue.snapshot().is_empty());
}

#[test]
fn queued_agents_run_sends_one_request_and_echoes_only_the_typed_line() {
    use naparnik_core::workmate::{AgentRole, Catalog, LoadOptions, Locations};

    let (mut app, queue) = busy();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join(".workmate/agents");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("x.md"), "---\ndescription: d\n---\ntext").unwrap();
    let locations = Locations {
        project: tmp.path().to_owned(),
        ..Locations::default()
    };
    let options = LoadOptions {
        enabled: true,
        project_trusted: true,
        roles: vec![AgentRole {
            name: "research",
            tools: Vec::new(),
        }],
        ..LoadOptions::default()
    };
    app.set_workmate(std::sync::Arc::new(Catalog::load(&locations, options)));
    assert!(enter(&mut app, "/agents run x task").is_empty());
    let request = "/agents run x task\n\n[naparnik command]\nStart one run_agent with agent \
                   \"x\" for this task:\ntask";
    assert_eq!(queue.snapshot(), [Queued::Message(request.into())]);
    let fx = event(&mut app, completed());
    assert_eq!(ops(&fx), [input(request)]);
    assert!(queue.snapshot().is_empty());
    let mut history = Vec::new();
    for effect in fx {
        if let AppEffect::InsertHistory(lines) = effect {
            history.extend(lines.iter().map(ToString::to_string));
        }
    }
    assert!(history.iter().any(|line| line == "› /agents run x task"));
    assert!(!history.join("\n").contains("[naparnik command]"));
}

#[test]
fn a_command_that_leaves_the_session_gives_back_the_rest() {
    let (mut app, queue) = busy();
    enter(&mut app, "/quit");
    enter(&mut app, "потом");
    let fx = event(&mut app, completed());
    assert!(fx.contains(&AppEffect::Quit), "{fx:?}");
    assert_eq!(ops(&fx), []);
    assert_eq!(app.input.text(), "потом");
    assert!(queue.snapshot().is_empty());
}

/// The list of `/rewind` is not for a running turn, and `/fork` leaves for another session: nothing
/// behind them starts a turn.
#[test]
fn rewind_and_fork_wait_for_the_turn_and_give_back_the_rest() {
    for (command, asked) in [
        ("/rewind", HostRequest::RewindList),
        ("/fork", HostRequest::Fork),
    ] {
        let (mut app, queue) = busy();
        assert!(enter(&mut app, command).is_empty());
        enter(&mut app, "потом");
        let fx = event(&mut app, completed());
        assert!(fx.contains(&AppEffect::Host(asked)), "{fx:?}");
        assert_eq!(ops(&fx), []);
        assert_eq!(app.input.text(), "потом");
        assert!(queue.snapshot().is_empty());
    }
}

#[test]
fn a_command_with_an_instruction_waits_as_a_command() {
    let (mut app, queue) = busy();
    enter(&mut app, "/review main");
    assert_eq!(queue.snapshot(), [Queued::Command("/review main".into())]);
    let sent = ops(&event(&mut app, completed()));
    let [Op::UserInput { text }] = sent.as_slice() else {
        panic!("{sent:?}");
    };
    assert!(text.starts_with("/review main\n\n"), "{text}");
}

#[test]
fn a_stopped_turn_returns_the_queue_to_the_field() {
    let error = r#"{"type":"error","kind":"network","message":"нет связи"}"#;
    let error: Event = serde_json::from_str(error).unwrap();
    for end in [Event::TurnInterrupted, error, completed()] {
        let (mut app, queue) = busy();
        for text in ["раз", "/status", "два"] {
            enter(&mut app, text);
        }
        app.input.set_text("черновик");
        assert_eq!(ops(&key(&mut app, KeyCode::Esc)), [Op::Interrupt]);
        let fx = event(&mut app, end);
        assert_eq!(ops(&fx), []);
        assert_eq!(app.input.text(), "раз\n\nдва\n\nчерновик");
        assert!(queue.snapshot().is_empty());
        assert!(format!("{fx:?}").contains("не выполнена: /status"));
        begin(&mut app, "ещё вопрос");
        enter(&mut app, "следом");
        assert_eq!(ops(&event(&mut app, completed())), [input("следом")]);
    }
    let (mut app, _) = busy();
    enter(&mut app, "/status");
    event(&mut app, Event::TurnInterrupted);
    assert_eq!(app.input.text(), "/status");
}

/// The label of a folded paste is not what the user wrote.
#[test]
fn a_draft_with_a_folded_paste_comes_back_in_full() {
    let (mut app, _) = busy();
    enter(&mut app, "раз");
    let pasted: Vec<String> = (1..=12).map(|n| format!("строка {n}")).collect();
    let pasted = pasted.join("\n");
    app.handle(AppInput::Paste(pasted.clone()));
    assert_eq!(app.input.text(), "[вставка 1, 12 строк]");
    event(&mut app, Event::TurnInterrupted);
    assert_eq!(app.input.expanded_text(), format!("раз\n\n{pasted}"));
}

#[test]
fn an_open_question_leaves_the_queue_alone() {
    let (mut app, queue) = busy();
    enter(&mut app, "y");
    event(
        &mut app,
        Event::ApprovalRequested {
            request_id: 1,
            call_id: None,
            kind: ApprovalKind::Tool,
            summary: "a.txt".into(),
            risk: None,
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        },
    );
    assert!(app.approval.is_some());
    assert!(!screen(&app).iter().any(|r| r.contains("В очереди")));
    assert_eq!(ops(&key(&mut app, KeyCode::Up)), []);
    assert_eq!(queue.snapshot(), [Queued::Message("y".into())]);
}

/// The user's own command waits like any command, never as a message for the model; the rest of the
/// queue goes on when it has ended.
#[test]
fn an_own_command_waits_for_the_turn_and_the_rest_follows_it() {
    let (mut app, queue) = busy();
    assert!(ops(&enter(&mut app, "!git status")).is_empty());
    enter(&mut app, "что вышло?");
    assert_eq!(taken(&queue), [""; 0]);
    let own = Op::UserCommand {
        command: "git status".into(),
    };
    assert_eq!(ops(&event(&mut app, completed())), [own]);
    event(&mut app, Event::TurnStarted);
    assert_eq!(ops(&event(&mut app, completed())), [input("что вышло?")]);
    assert!(queue.snapshot().is_empty());
}
