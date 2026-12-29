//! `/loop` in the TUI app: runs by the app's clock (ticks), only while idle; the draft in the
//! input field survives; Esc stops the loop of the interrupted run; the status line shows the
//! loops; the budget threshold and forbidden tasks.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::PermissionMode;
use naparnik_core::loops::{LoopLimits, LoopPace, PaceDecision};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::queue::MessageQueue;
use naparnik_core::user_question::UserQuestion;
use naparnik_core::workmate::{Catalog, LoadOptions, Locations};
use naparnik_tui::host::{HostReply, RewindEntry};
use naparnik_tui::{App, AppEffect, AppInput, AppOptions, draw};
use ratatui::Terminal;
use ratatui::backend::TestBackend;

const SEC: Duration = Duration::from_secs(1);

struct T {
    app: App,
    now: Instant,
    pace: LoopPace,
}

fn text_of(fx: &[AppEffect]) -> Vec<String> {
    assert!(
        fx.iter().all(|e| !matches!(
            e,
            AppEffect::InsertMarkdown(_) | AppEffect::InsertLayoutHistory(_)
        )),
        "adaptive history effect in inline test"
    );
    let mut out = Vec::new();
    for e in fx {
        match e {
            AppEffect::SendOp(Op::UserInput { text }) => out.push(format!("send {text}")),
            AppEffect::SendOp(op) => out.push(format!("op {op:?}")),
            AppEffect::InsertHistory(lines) => out.extend(lines.iter().map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })),
            AppEffect::InsertMarkdown(_) | AppEffect::InsertLayoutHistory(_) => {}
            AppEffect::Host(request) => out.push(format!("host {request:?}")),
            AppEffect::Quit => out.push("quit".into()),
            AppEffect::Resume(_) => out.push("resume".into()),
            AppEffect::Edit(_) | AppEffect::EditFile(_) => out.push("edit".into()),
            AppEffect::Mouse(on) => out.push(format!("mouse {on}")),
            AppEffect::TerminalCopy(text) => out.push(format!("terminal copy {text}")),
        }
    }
    out
}

impl T {
    fn new() -> Self {
        let mut app = App::new(AppOptions {
            width: 100,
            height: 20,
            no_color: true,
            mode: PermissionMode::Ask,
            trusted: true,
        });
        let pace = LoopPace::new();
        app.set_loops(LoopLimits::default(), 97, pace.clone());
        let mut t = Self {
            app,
            now: Instant::now(),
            pace,
        };
        t.tick(SEC);
        t
    }

    fn tick(&mut self, by: Duration) -> Vec<String> {
        self.now += by;
        text_of(&self.app.handle(AppInput::Tick(self.now)))
    }

    fn key(&mut self, code: KeyCode) -> Vec<String> {
        self.now += Duration::from_millis(40);
        let key = KeyEvent::new(code, KeyModifiers::NONE);
        text_of(&self.app.handle(AppInput::Key(key, self.now)))
    }

    fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            self.key(KeyCode::Char(c));
        }
    }

    fn submit(&mut self, text: &str) -> Vec<String> {
        self.type_text(text);
        self.key(KeyCode::Enter)
    }

    fn ev(&mut self, event: Event) -> Vec<String> {
        text_of(&self.app.handle(AppInput::Engine(event)))
    }

    /// The turn of the last sent message starts and completes.
    fn turn(&mut self) -> Vec<String> {
        let mut out = self.ev(Event::TurnStarted);
        out.extend(self.ev(completed()));
        out
    }

    fn status_line(&self) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 6)).unwrap();
        terminal.draw(|f| draw(&self.app, f)).unwrap();
        let buf = terminal.backend().buffer();
        let rows: Vec<String> = (0..6u16)
            .map(|y| (0..100u16).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        rows.join("\n")
    }
}

fn completed() -> Event {
    Event::TurnCompleted {
        last_message_uuid: Some("a".into()),
        denied_calls: 0,
        executed_calls: 0,
        stopped_by_user: false,
    }
}

fn has(out: &[String], needle: &str) -> bool {
    out.iter().any(|l| l.contains(needle))
}

#[test]
fn a_fixed_loop_runs_twice_as_time_passes_and_the_draft_survives() {
    let mut t = T::new();
    let out = t.submit("/loop 1m скажи время");
    assert!(has(&out, "Цикл 1: каждые 1 мин."), "{out:?}");
    assert!(has(&out, "› [цикл 1, повтор 1] скажи время"), "{out:?}");
    assert_eq!(out.last().map(String::as_str), Some("send скажи время"));
    assert!(t.turn().iter().all(|l| !l.starts_with("send")));
    t.type_text("черновик");
    assert!(
        t.status_line().contains("цикл: 1, через 0:5"),
        "{}",
        t.status_line()
    );
    // Not yet due: nothing is sent.
    let out = t.tick(30 * SEC);
    assert!(!has(&out, "send"), "{out:?}");
    // One minute after the start of run 1.
    let out = t.tick(30 * SEC);
    assert!(has(&out, "› [цикл 1, повтор 2] скажи время"), "{out:?}");
    assert_eq!(out.last().map(String::as_str), Some("send скажи время"));
    assert_eq!(t.app.input.text(), "черновик");
    // Due again while the turn runs: nothing until it ends (no overlap).
    t.ev(Event::TurnStarted);
    assert!(!has(&t.tick(70 * SEC), "send"));
    assert!(!has(&t.ev(completed()), "send"));
    let out = t.tick(SEC);
    assert!(
        has(&out, "[цикл 1, повтор 3]"),
        "a late run fires once: {out:?}"
    );
    t.ev(Event::TurnStarted);
    t.ev(completed());
    assert!(!has(&t.tick(SEC), "send"));
    assert_eq!(t.app.input.text(), "черновик");
}

#[test]
fn a_user_message_goes_before_a_due_run() {
    let mut t = T::new();
    t.submit("/loop 1m a");
    t.turn();
    t.now += 61 * SEC;
    // The first input after the due time is the user's message: it is sent, the run waits.
    let out = t.submit("вопрос");
    assert_eq!(out.last().map(String::as_str), Some("send вопрос"));
    assert!(!has(&out, "[цикл 1"), "{out:?}");
    assert!(!has(&t.tick(SEC), "send"), "the turn has not started yet");
    t.ev(Event::TurnStarted);
    assert!(!has(&t.ev(completed()), "send"));
    let out = t.tick(SEC);
    assert!(has(&out, "[цикл 1, повтор 2] a"), "{out:?}");
}

#[test]
fn esc_during_a_loop_turn_stops_that_loop() {
    let mut t = T::new();
    t.submit("/loop 5m a");
    t.turn();
    t.submit("/loop 1m b");
    t.ev(Event::TurnStarted);
    let out = t.key(KeyCode::Esc);
    assert_eq!(out, ["op Interrupt"]);
    let out = t.ev(Event::TurnInterrupted);
    assert!(has(&out, "Цикл 2 остановлен: ход прерван."), "{out:?}");
    let out = t.submit("/loop list");
    assert!(has(&out, "  1  каждые 5 мин  повторов: 1"), "{out:?}");
    assert!(!has(&out, "  2  "), "{out:?}");
    let out = t.submit("/loop stop");
    assert!(has(&out, "Цикл 1 остановлен: по команде."), "{out:?}");
    assert!(!t.status_line().contains("цикл:"));
}

#[test]
fn the_budget_threshold_stops_the_loop_before_its_run() {
    let mut t = T::new();
    t.submit("/loop 1m a");
    t.ev(Event::TurnStarted);
    t.ev(Event::Budget {
        sliding_5h_percent: 98.0,
        weekly_percent: 10.0,
        sliding_5h_growth: None,
        weekly_growth: None,
    });
    t.ev(completed());
    let out = t.tick(60 * SEC);
    assert!(
        has(
            &out,
            "Цикл 1 остановлен: использование лимита ключа достигло 97 % (budget.stop_percent)."
        ),
        "{out:?}"
    );
    assert!(has(&out, "host Budget"), "{out:?}");
    assert!(!has(&out, "send"), "{out:?}");
}

#[test]
fn forbidden_and_invalid_tasks_are_refused() {
    let mut t = T::new();
    let out = t.submit("/loop 5m /quit");
    assert!(
        has(&out, "Команду /quit нельзя повторять в цикле"),
        "{out:?}"
    );
    assert!(!out.contains(&"quit".to_owned()), "{out:?}");
    let out = t.submit("/loop 30s a");
    assert!(has(&out, "Интервал 30s меньше минуты"), "{out:?}");
    let out = t.submit("/loop 5m /resume");
    assert!(
        has(&out, "Команду /resume нельзя повторять в цикле"),
        "{out:?}"
    );
    assert!(!has(&t.tick(600 * SEC), "send"));
}

#[test]
fn a_self_paced_loop_follows_loop_next_and_loop_stop() {
    let mut t = T::new();
    let out = t.submit("/loop следи за сборкой");
    let sent = out.last().unwrap();
    let typed = "send /loop следи за сборкой\n\n[naparnik command]\n";
    assert!(
        sent.matches("следи за сборкой").count() == 1
            && sent.starts_with(&format!("{typed}[This task runs in a loop, run 1.")),
        "{sent}"
    );
    assert!(t.pace.offered());
    t.ev(Event::TurnStarted);
    assert!(t.pace.decide(PaceDecision::Next(60 * SEC)));
    assert!(!has(&t.ev(completed()), "остановлен"));
    assert!(!has(&t.tick(59 * SEC), "send"));
    let out = t.tick(SEC);
    assert!(has(&out, "[цикл 1, повтор 2]"), "{out:?}");
    t.ev(Event::TurnStarted);
    assert!(t.pace.decide(PaceDecision::Stop("готово".into())));
    let out = t.ev(completed());
    assert!(
        has(&out, "Цикл 1 остановлен: модель закончила цикл: готово."),
        "{out:?}"
    );
    assert!(!t.pace.offered());
}

fn goal_turn(t: &mut T, met: Option<bool>) -> Vec<String> {
    t.ev(Event::TurnStarted);
    if let Some(met) = met {
        let reason = "проверено".into();
        assert!(t.pace.decide(PaceDecision::Goal { met, reason }));
    }
    t.ev(completed())
}

#[test]
fn a_goal_goes_on_by_itself_until_it_is_met() {
    let mut t = T::new();
    let out = t.submit("/goal /status работает");
    assert!(has(&out, "› [цель, ход 1] /status работает"), "{out:?}");
    let sent = out.last().unwrap();
    let typed = "send /goal /status работает\n\n[naparnik command]\n";
    assert!(
        sent.matches("/status работает").count() == 1
            && sent.starts_with(&format!("{typed}[This is a goal: ")),
        "{sent}"
    );
    t.type_text("черновик");
    assert!(!has(&goal_turn(&mut t, None), "send"));
    let out = t.tick(SEC);
    assert!(has(&out, "[цель, ход 2]"), "{out:?}");
    assert!(t.status_line().contains("цель: ход 2 из 50"));
    goal_turn(&mut t, Some(false));
    assert!(has(&t.tick(SEC), "not met (проверено)"));
    let out = goal_turn(&mut t, Some(true));
    assert!(has(&out, "Цель достигнута: проверено"), "{out:?}");
    assert!(!has(&t.tick(SEC), "send"));
    assert_eq!(t.app.input.text(), "черновик");
    assert!(!t.status_line().contains("цель:"));
}

#[test]
fn goal_and_goal_stop_answer_during_a_turn() {
    let mut t = T::new();
    t.submit("/goal x");
    t.ev(Event::TurnStarted);
    assert!(has(&t.submit("/goal"), "ход 1 из 50"));
    assert!(has(&t.submit("/goal stop"), "Цель снята: по команде."));
    t.ev(completed());
    assert!(!has(&t.tick(SEC), "send"));
}

/// Esc stops the goal in its own turn and in one of the user's messages between its turns.
#[test]
fn an_interruption_stops_the_goal() {
    for own in [true, false] {
        let mut t = T::new();
        t.submit("/goal x");
        if !own {
            goal_turn(&mut t, None);
            t.submit("вопрос");
        }
        t.ev(Event::TurnStarted);
        assert_eq!(t.key(KeyCode::Esc), ["op Interrupt"]);
        let out = t.ev(Event::TurnInterrupted);
        assert!(has(&out, "Цель снята: ход прерван."), "{own}: {out:?}");
        assert!(!has(&t.tick(SEC), "send"), "{own}");
    }
}

#[test]
fn esc_during_the_error_hook_stops_the_goal_and_keeps_the_error() {
    let error = r#"{"type":"error","kind":"network","message":"нет связи"}"#;
    for interrupt in [false, true] {
        let mut t = T::new();
        t.submit("/goal x");
        goal_turn(&mut t, None);
        t.submit("вопрос");
        t.ev(Event::TurnStarted);
        if interrupt {
            assert_eq!(t.key(KeyCode::Esc), ["op Interrupt"]);
        }
        let out = t.ev(serde_json::from_str(error).unwrap());
        assert!(has(&out, "нет связи"), "{out:?}");
        assert_eq!(has(&out, "Цель снята: ход прерван."), interrupt, "{out:?}");
        assert_eq!(has(&t.tick(SEC), "send"), !interrupt);
    }
}

#[test]
fn the_budget_threshold_stops_the_goal() {
    let mut t = T::new();
    t.submit("/goal x");
    t.ev(Event::TurnStarted);
    t.ev(Event::Budget {
        sliding_5h_percent: 98.0,
        weekly_percent: 10.0,
        sliding_5h_growth: None,
        weekly_growth: None,
    });
    t.ev(completed());
    let out = t.tick(SEC);
    assert!(has(&out, "достигло 97 % (budget.stop_percent)"), "{out:?}");
    assert!(!has(&out, "send"), "{out:?}");
}

/// What waited in the queue goes before the next turn of the goal: a message, a side question, and
/// `/rewind`, whose list the goal does not close.
#[test]
fn the_queue_goes_before_the_next_turn_of_the_goal() {
    let mut t = T::new();
    t.app.set_queue(MessageQueue::default());
    t.submit("/goal x");
    t.ev(Event::TurnStarted);
    for typed in ["сначала это", "/btw что это?", "/rewind"] {
        assert!(t.submit(typed).is_empty(), "{typed}");
    }
    let out = t.ev(completed());
    assert_eq!(out.last().map(String::as_str), Some("send сначала это"));
    assert!(!has(&t.tick(SEC), "send"));
    let out = t.turn();
    assert!(has(&out, "op Btw { text: \"что это?\" }"), "{out:?}");
    assert!(!has(&t.tick(SEC), "send"), "the answer has not begun");
    assert!(has(&t.turn(), "host RewindList"));
    assert!(!has(&t.tick(SEC), "send"), "the list is on its way");
    let entry = RewindEntry {
        message: 0,
        label: "x".into(),
    };
    let list = HostReply::RewindList(vec![entry]);
    assert!(!has(&text_of(&t.app.handle(AppInput::Host(list))), "send"));
    assert!(!has(&t.tick(SEC), "send"), "the list is open");
    t.key(KeyCode::Esc);
    assert!(has(&t.tick(SEC), "[цель, ход 2]"));
}

#[test]
fn a_new_conversation_ends_the_goal_and_btw_needs_a_question() {
    let mut t = T::new();
    t.submit("/goal x");
    goal_turn(&mut t, None);
    assert!(has(&t.submit("/new"), "Цель снята: по команде."));
    assert!(!has(&t.tick(SEC), "send"));
    let out = t.submit("/btw");
    assert!(has(&out, "Укажите вопрос: /btw <вопрос>"), "{out:?}");
    assert!(!has(&out, "op "), "{out:?}");
}

/// "No" at the limit of rounds or of server calls, in the goal's turn and in the user's.
#[test]
fn a_refusal_at_a_limit_ends_the_goal() {
    for own in [true, false] {
        let mut t = T::new();
        t.submit("/goal x");
        if !own {
            goal_turn(&mut t, None);
            t.submit("вопрос");
        }
        t.ev(Event::TurnStarted);
        let out = t.ev(Event::TurnCompleted {
            last_message_uuid: Some("a".into()),
            denied_calls: 0,
            executed_calls: 7,
            stopped_by_user: true,
        });
        let notice = "Цель снята: вы не разрешили продолжать ход.";
        assert!(has(&out, notice), "{own}: {out:?}");
        assert!(!has(&t.tick(SEC), "send"), "{own}");
    }
}

/// A plan left without an answer interrupts the turn, and with it the goal.
#[test]
fn esc_on_the_plan_ends_the_goal() {
    let mut t = T::new();
    t.submit("/goal x");
    t.ev(Event::TurnStarted);
    t.ev(Event::Question {
        request_id: 1,
        call_id: Some("c1".into()),
        question: UserQuestion::Plan {
            plan: "1. Шаг".into(),
        },
    });
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    terminal.draw(|f| draw(&t.app, f)).unwrap();
    t.tick(SEC);
    t.tick(SEC);
    let mut out = t.key(KeyCode::Esc);
    out.extend(t.tick(SEC));
    assert!(has(&out, "op Interrupt"), "{out:?}");
    let out = t.ev(Event::TurnInterrupted);
    assert!(has(&out, "Цель снята: ход прерван."), "{out:?}");
    assert!(!has(&t.tick(SEC), "send"));
}

#[test]
fn esc_in_the_turn_of_a_loop_ends_the_goal_too() {
    let mut t = T::new();
    t.submit("/loop 1m y");
    t.turn();
    t.submit("/goal x");
    t.ev(Event::TurnStarted);
    t.tick(61 * SEC);
    t.ev(completed());
    let out = t.tick(SEC);
    assert!(has(&out, "[цикл 1, повтор 2]"), "{out:?}");
    t.ev(Event::TurnStarted);
    t.key(KeyCode::Esc);
    let out = t.ev(Event::TurnInterrupted);
    assert!(has(&out, "Цикл 1 остановлен: ход прерван."), "{out:?}");
    assert!(has(&out, "Цель снята: ход прерван."), "{out:?}");
    assert!(!has(&t.tick(SEC), "send"));
}

/// The tools of a skill run longer than the goal waits for other answers of the host.
#[test]
fn the_message_of_a_skill_goes_before_the_next_turn_of_the_goal() {
    let dir = tempfile::tempdir().unwrap();
    let skill = dir.path().join(".workmate/skills/fixture-tool");
    std::fs::create_dir_all(skill.join("tools")).unwrap();
    std::fs::write(skill.join("SKILL.md"), "!tool('read')").unwrap();
    std::fs::write(
        skill.join("tools/read.json"),
        r#"{"name":"Read","arguments":{"path":"fixture.txt"}}"#,
    )
    .unwrap();
    let catalog = Catalog::load(
        &Locations {
            project: dir.path().to_owned(),
            ..Locations::default()
        },
        LoadOptions {
            enabled: true,
            project_trusted: true,
            tools: vec!["read_file".to_owned()],
            cwd: dir.path().to_owned(),
            ..LoadOptions::default()
        },
    );
    let mut t = T::new();
    t.app.set_workmate(Arc::new(catalog));
    t.submit("/goal x");
    goal_turn(&mut t, None);
    let out = t.submit("/fixture-tool");
    assert!(has(&out, "host SkillTools"), "{out:?}");
    assert!(!has(&t.tick(60 * SEC), "send"));
    let reply = HostReply::SkillResults {
        id: 1,
        results: vec!["файл".into()],
        warnings: Vec::new(),
    };
    let out = text_of(&t.app.handle(AppInput::Host(reply)));
    let sent = "send /fixture-tool\n\n[naparnik command]\nфайл";
    assert!(has(&out, sent), "{out:?}");
    assert!(!has(&t.tick(SEC), "send"), "its turn has not begun");
    t.turn();
    assert!(has(&t.tick(SEC), "[цель, ход 2]"));
}

/// A compaction is no turn, but the next one waits for it, and its error does not end the goal.
#[test]
fn the_goal_waits_for_a_compaction() {
    for end in [
        Event::Compacted {
            status: "compact_finished".into(),
        },
        Event::Warning {
            message: "сбой".into(),
        },
        serde_json::from_str(r#"{"type":"error","kind":"network","message":"сбой"}"#).unwrap(),
    ] {
        let mut t = T::new();
        t.app.set_queue(MessageQueue::default());
        t.submit("/goal x");
        t.ev(Event::TurnStarted);
        assert!(t.submit("/compact").is_empty());
        assert!(has(&t.ev(completed()), "op Compact"));
        assert!(!has(&t.tick(60 * SEC), "send"), "{end:?}");
        let out = t.ev(end.clone());
        assert!(!has(&out, "Цель снята"), "{end:?}: {out:?}");
        assert!(has(&t.tick(SEC), "[цель, ход 2]"), "{end:?}");
    }
}

#[test]
fn three_turns_that_did_nothing_end_the_goal() {
    let mut t = T::new();
    t.submit("/goal x");
    for _ in 0..2 {
        assert!(!has(&goal_turn(&mut t, None), "Цель снята"));
        assert!(has(&t.tick(SEC), "send"));
    }
    let out = goal_turn(&mut t, None);
    assert!(has(&out, "Цель снята: 3 хода подряд"), "{out:?}");
    assert!(!has(&t.tick(SEC), "send"));
}
