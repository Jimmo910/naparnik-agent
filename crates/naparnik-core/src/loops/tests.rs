use super::*;

const MIN: Duration = Duration::from_secs(60);

fn sched() -> (Scheduler, LoopPace, Instant) {
    let pace = LoopPace::new();
    (
        Scheduler::new(LoopLimits::default(), pace.clone()),
        pace,
        Instant::now(),
    )
}

fn start(s: &mut Scheduler, now: Instant) -> Run {
    let (run, stopped) = s.take_due(now, None);
    assert!(stopped.is_empty(), "{stopped:?}");
    run.expect("a run is due")
}

/// A fixed loop: run 1 at once, then one interval after the START of the previous run; nothing
/// while a run is in progress (no overlap); a run that became due during a long turn fires once.
#[test]
fn a_fixed_loop_fires_start_to_start_without_overlap_and_late_runs_fire_once() {
    let (mut s, _, t0) = sched();
    assert_eq!(s.create(Some(5 * MIN), "скажи время", t0), Ok(1));
    let run = start(&mut s, t0);
    assert_eq!((run.number, run.run, run.self_paced), (1, 1, false));
    assert_eq!(run.message(), "скажи время");
    assert_eq!(run.mark(), "[цикл 1, повтор 1]");
    // In progress: nothing else starts, even when the time has come.
    assert_eq!(s.take_due(t0 + 10 * MIN, None), (None, Vec::new()));
    assert_eq!(s.next_due(), None);
    // The turn took 2 minutes; the next run is due 5 minutes after the start, not the end.
    assert!(
        s.run_finished(RunOutcome::Completed, t0 + 2 * MIN)
            .is_empty()
    );
    assert_eq!(s.next_due(), Some(t0 + 5 * MIN));
    assert_eq!(s.countdown(t0 + 2 * MIN), Some(3 * MIN));
    assert_eq!(s.take_due(t0 + 4 * MIN, None).0, None);
    let run = start(&mut s, t0 + 5 * MIN);
    assert_eq!(run.run, 2);
    // A turn of 17 minutes: three intervals passed, one run is due, once.
    assert!(
        s.run_finished(RunOutcome::Completed, t0 + 22 * MIN)
            .is_empty()
    );
    let late = start(&mut s, t0 + 22 * MIN);
    assert_eq!(late.run, 3);
    assert!(
        s.run_finished(RunOutcome::Completed, t0 + 23 * MIN)
            .is_empty()
    );
    assert_eq!(s.take_due(t0 + 23 * MIN, None).0, None);
    assert_eq!(s.next_due(), Some(t0 + 27 * MIN));
}

#[test]
fn intervals_are_parsed_within_one_minute_and_a_day() {
    let ok = |w: &str| parse_interval(w).map(|r| r.map(|d| d.as_secs()));
    for (word, secs) in [
        ("1m", 60),
        ("60s", 60),
        ("5m", 300),
        ("90", 5400),
        ("1", 60),
        ("1h", 3600),
        ("1h30m", 5400),
        ("24h", 86_400),
        ("23h59m60s", 86_400),
    ] {
        assert_eq!(ok(word), Some(Ok(secs)), "{word}");
    }
    for word in ["30s", "59s", "0", "0m"] {
        assert_eq!(
            ok(word),
            Some(Err(LoopError::TooShort(word.into()))),
            "{word}"
        );
    }
    for word in ["25h", "1441", "99999999999999999999h"] {
        assert_eq!(
            ok(word),
            Some(Err(LoopError::TooLong(word.into()))),
            "{word}"
        );
    }
    for word in ["1h30", "5mm", "1hm"] {
        assert_eq!(
            ok(word),
            Some(Err(LoopError::BadInterval(word.into()))),
            "{word}"
        );
    }
    for word in ["скажи", "5x", "h1", "", "1.5h", "-5m"] {
        assert_eq!(ok(word), None, "{word}");
    }
    assert!(
        LoopError::TooShort("30s".into())
            .to_string()
            .contains("меньше минуты")
    );
}

#[test]
fn loop_commands_are_parsed() {
    use crate::slash::{Command, parse};
    let lp = |s: &str| match parse(s) {
        Some(Command::Loop(c)) => c,
        other => panic!("{s}: {other:?}"),
    };
    assert_eq!(lp("/loop"), LoopCommand::List);
    assert_eq!(lp("/loop list"), LoopCommand::List);
    assert_eq!(lp("/loop stop"), LoopCommand::Stop(LoopTarget::Only));
    assert_eq!(lp("/loop stop 2"), LoopCommand::Stop(LoopTarget::Number(2)));
    assert_eq!(lp("/loop stop all"), LoopCommand::Stop(LoopTarget::All));
    assert_eq!(
        lp("/loop stop x"),
        LoopCommand::Invalid(LoopError::BadStop("x".into()))
    );
    assert_eq!(
        lp("/loop 5m  скажи время "),
        LoopCommand::Start {
            interval: Some(5 * MIN),
            task: "скажи время".into()
        }
    );
    assert_eq!(
        lp("/loop следи за сборкой"),
        LoopCommand::Start {
            interval: None,
            task: "следи за сборкой".into()
        }
    );
    assert_eq!(
        lp("/loop 30m /status"),
        LoopCommand::Start {
            interval: Some(30 * MIN),
            task: "/status".into()
        }
    );
    assert_eq!(
        lp("/loop 30s x"),
        LoopCommand::Invalid(LoopError::TooShort("30s".into()))
    );
    assert_eq!(lp("/loop 5m"), LoopCommand::Invalid(LoopError::NoTask));
    for (task, name) in [
        ("/loop", "/loop"),
        ("/loop 5m x", "/loop"),
        ("/quit", "/quit"),
        ("/exit", "/quit"),
        ("/new", "/new"),
        ("/resume 2", "/resume"),
        ("/mode plan", "/mode"),
        ("/mouse", "/mouse"),
        ("/theme light", "/theme"),
        ("/config", "/config"),
        ("/finish", "/finish"),
        ("/agents ask", "/agents"),
        ("/sessions", "/sessions"),
        ("/fork", "/fork"),
    ] {
        assert_eq!(
            lp(&format!("/loop 5m {task}")),
            LoopCommand::Invalid(LoopError::Forbidden(name)),
            "{task}"
        );
    }
    assert_eq!(
        lp("/loop 5m /what"),
        LoopCommand::Invalid(LoopError::UnknownTask("/what".into()))
    );
    assert_eq!(
        lp("/loop /status"),
        LoopCommand::Invalid(LoopError::CommandNeedsInterval)
    );
}

#[test]
fn zero_runs_stops_a_loop_and_a_goal_before_their_first_turn() {
    let limits = LoopLimits {
        max_runs: 0,
        ..LoopLimits::default()
    };
    let mut s = Scheduler::new(limits, LoopPace::new());
    let now = Instant::now();
    let number = s.create(Some(MIN), "a", now).unwrap();
    let stopped = |number| Stopped {
        number,
        reason: StopReason::MaxRuns(0),
    };
    assert_eq!(s.take_due(now, None), (None, vec![stopped(number)]));
    assert!(s.is_empty());
    goal(&mut s, "b", now);
    assert_eq!(s.take_due(now, None), (None, vec![stopped(0)]));
    assert!(s.is_empty());
    assert!(!s.is_running());
}

#[test]
fn limits_max_loops_max_runs_and_max_age() {
    let limits = LoopLimits {
        max_loops: 2,
        max_runs: 2,
        max_age: 60 * MIN,
    };
    let mut s = Scheduler::new(limits, LoopPace::new());
    let t0 = Instant::now();
    assert_eq!(s.create(Some(MIN), "a", t0), Ok(1));
    assert_eq!(s.create(Some(10 * MIN), "b", t0), Ok(2));
    assert_eq!(s.create(Some(MIN), "c", t0), Err(LoopError::TooMany(2)));
    // max_runs: the second run of loop 1 ends it.
    assert_eq!(start(&mut s, t0).number, 1);
    assert!(s.run_finished(RunOutcome::Completed, t0).is_empty());
    assert_eq!(start(&mut s, t0).number, 2);
    assert!(s.run_finished(RunOutcome::Completed, t0).is_empty());
    assert_eq!(start(&mut s, t0 + MIN).number, 1);
    let ended = s.run_finished(RunOutcome::Completed, t0 + MIN);
    assert_eq!(
        ended,
        vec![Stopped {
            number: 1,
            reason: StopReason::MaxRuns(2)
        }]
    );
    assert!(ended[0].to_string().contains("max_runs"));
    // max_age: loop 2 is an hour old at its next due time.
    let (run, stopped) = s.take_due(t0 + 60 * MIN, None);
    assert_eq!(run, None);
    assert_eq!(
        stopped,
        vec![Stopped {
            number: 2,
            reason: StopReason::MaxAge(1)
        }]
    );
    assert!(s.is_empty());
    // Numbers are not reused.
    assert_eq!(s.create(Some(MIN), "d", t0 + 61 * MIN), Ok(3));
}

#[test]
fn stop_by_number_the_only_one_and_all() {
    let (mut s, _, t0) = sched();
    assert_eq!(s.stop(LoopTarget::Only), Err(LoopError::NoLoops));
    s.create(Some(MIN), "a", t0).unwrap();
    s.create(Some(MIN), "b", t0).unwrap();
    s.create(Some(MIN), "c", t0).unwrap();
    assert_eq!(s.stop(LoopTarget::Only), Err(LoopError::Ambiguous(3)));
    assert_eq!(s.stop(LoopTarget::Number(7)), Err(LoopError::NoSuch(7)));
    let stopped = s.stop(LoopTarget::Number(2)).unwrap();
    assert_eq!(
        stopped,
        vec![Stopped {
            number: 2,
            reason: StopReason::Command
        }]
    );
    assert_eq!(stopped[0].to_string(), "Цикл 2 остановлен: по команде.");
    let list = s.list_text(t0);
    assert!(
        list.contains("  1  каждые 1 мин  повторов: 0  следующий: через 0:00  a"),
        "{list}"
    );
    assert!(!list.contains("  2  "), "{list}");
    assert_eq!(s.stop(LoopTarget::All).unwrap().len(), 2);
    assert_eq!(s.list_text(t0), "Циклов нет.");
    s.create(Some(MIN), "d", t0).unwrap();
    assert_eq!(s.stop(LoopTarget::Only).unwrap()[0].number, 4);
}

/// A self-paced loop: the tools are offered while it exists; `loop_next` schedules the next run
/// with the clamp, `loop_stop` ends it, a turn with neither ends it; outside a run nothing is
/// recorded. Interrupted and failed runs end their loops.
#[test]
fn a_self_paced_loop_follows_the_model() {
    let (mut s, pace, t0) = sched();
    assert!(!pace.offered());
    assert!(!pace.decide(PaceDecision::Next(MIN)), "no run: refused");
    s.create(None, "следи", t0).unwrap();
    assert!(pace.offered());
    let run = start(&mut s, t0);
    assert!(run.self_paced);
    let first = run.message();
    assert_eq!(first.matches(&run.task).count(), 1);
    assert!(
        first.starts_with("/loop следи\n\n[naparnik command]\n[This task runs in a loop, run 1.")
    );
    assert!(first.contains("loop_next(delay_seconds, reason)"));
    assert!(pace.decide(PaceDecision::Next(clamp_delay(5))));
    assert!(s.run_finished(RunOutcome::Completed, t0 + MIN).is_empty());
    assert_eq!(
        s.next_due(),
        Some(t0 + 2 * MIN),
        "clamped to 60 s from the end"
    );
    assert_eq!(clamp_delay(10_000), PACE_MAX);
    assert_eq!(clamp_delay(600), 10 * MIN);
    let run = start(&mut s, t0 + 2 * MIN);
    assert_eq!(run.run, 2);
    assert!(run.message().contains("run 2."));
    assert!(pace.decide(PaceDecision::Stop("готово".into())));
    let ended = s
        .run_finished(RunOutcome::Completed, t0 + 3 * MIN)
        .remove(0);
    assert_eq!(ended.reason, StopReason::Model("готово".into()));
    assert_eq!(
        ended.to_string(),
        "Цикл 1 остановлен: модель закончила цикл: готово."
    );
    assert!(!pace.offered());
    assert!(!pace.decide(PaceDecision::Next(MIN)), "the run is over");

    // Neither call: the loop ends.
    s.create(None, "x", t0).unwrap();
    start(&mut s, t0);
    let ended = s.run_finished(RunOutcome::Completed, t0).remove(0);
    assert_eq!(ended.reason, StopReason::NoDecision);
    // An interrupted run ends its loop even after loop_next; a failed one too.
    s.create(None, "y", t0).unwrap();
    start(&mut s, t0);
    pace.decide(PaceDecision::Next(MIN));
    let ended = s.run_finished(RunOutcome::Interrupted, t0).remove(0);
    assert_eq!(ended.reason, StopReason::Interrupted);
    s.create(Some(MIN), "z", t0).unwrap();
    start(&mut s, t0);
    let ended = s.run_finished(RunOutcome::Failed, t0).remove(0);
    assert_eq!(ended.reason, StopReason::Failed);
}

#[test]
fn over_budget_stops_the_due_loop_instead_of_running_it() {
    assert_eq!(over_budget(Some(96.9), Some(10.0), 97), None);
    assert_eq!(over_budget(None, Some(97.0), 97), Some(97));
    assert_eq!(over_budget(None, None, 97), None);
    let (mut s, _, t0) = sched();
    s.create(Some(MIN), "a", t0).unwrap();
    let (run, stopped) = s.take_due(t0, over_budget(Some(98.0), None, 97));
    assert_eq!(run, None);
    assert_eq!(stopped[0].reason, StopReason::Budget(97));
    assert!(stopped[0].to_string().contains("budget.stop_percent"));
    assert!(s.is_empty());
}

#[test]
fn status_and_list_texts() {
    let (mut s, _, t0) = sched();
    assert_eq!(s.status_text(t0), None);
    s.create(Some(5 * MIN), &"д".repeat(70), t0).unwrap();
    start(&mut s, t0);
    assert!(
        s.run_finished(RunOutcome::Completed, t0 + Duration::from_secs(48))
            .is_empty()
    );
    let now = t0 + Duration::from_secs(48);
    assert_eq!(s.status_text(now).as_deref(), Some("цикл: 1, через 4:12"));
    let list = s.list_text(now);
    assert!(
        list.starts_with("Циклы:\n  1  каждые 5 мин  повторов: 1  следующий: через 4:12  "),
        "{list}"
    );
    assert!(list.ends_with(&format!("{}…", "д".repeat(60))), "{list}");
    s.create(None, "сам", t0).unwrap();
    assert!(s.list_text(now).contains("  2  сам  повторов: 0"));
    assert_eq!(
        created_text(1, Some(90 * MIN)),
        "Цикл 1: каждые 1 ч 30 мин."
    );
    s.clear();
    assert!(s.is_empty());
}

fn goal(s: &mut Scheduler, condition: &str, now: Instant) -> String {
    s.goal_command(GoalCommand::Set(condition.into()), now)
}

fn check(met: bool, reason: &str) -> PaceDecision {
    PaceDecision::Goal {
        met,
        reason: reason.into(),
    }
}

/// Turns follow each other without a pause; a turn without a report and one of "not met" go on,
/// "met" ends the goal.
#[test]
fn a_goal_goes_on_until_the_model_reports_it_met() {
    let (mut s, pace, t0) = sched();
    let created = goal(&mut s, "тесты проходят", t0);
    assert!(created.starts_with("Цель: тесты проходят. "), "{created}");
    assert!(pace.goal_offered() && !pace.offered());
    assert!(!pace.decide(check(true, "рано")), "no turn: refused");
    let run = start(&mut s, t0);
    assert_eq!(run.mark(), "[цель, ход 1]");
    let first = run.message();
    let typed = "/goal тесты проходят\n\n[naparnik command]\n";
    assert_eq!(first.matches(&run.task).count(), 1);
    assert!(first.starts_with(&format!("{typed}[This is a goal: ")));
    assert!(first.contains("turn 1. Before you end the turn"), "{first}");
    assert!(!pace.decide(PaceDecision::Next(MIN)), "not a loop");

    let t1 = t0 + MIN;
    assert!(s.run_finished(RunOutcome::Completed, t1).is_empty());
    assert_eq!(s.next_due(), Some(t1));
    let state = s.goal_command(GoalCommand::Show, t1);
    assert_eq!(
        state,
        "Цель: тесты проходят\n  ход 1 из 50, прошло 1 мин\n  последняя проверка: модель не \
         сообщила итог, условие считается невыполненным"
    );
    let run = start(&mut s, t1);
    assert!(run.message().contains("ended without goal_check"));
    assert!(pace.decide(check(false, "два теста падают")));
    assert!(s.run_finished(RunOutcome::Completed, t1).is_empty());
    assert_eq!(s.status_text(t1).as_deref(), Some("цель: ход 2 из 50"));

    let run = start(&mut s, t1);
    assert_eq!(run.run, 3);
    assert!(run.message().contains("not met (два теста падают)."));
    // The last report of a turn wins.
    assert!(pace.decide(check(false, "ещё один")));
    assert!(pace.decide(check(true, "все прошли")));
    let ended = s.run_finished(RunOutcome::Completed, t1).remove(0);
    assert_eq!(ended.reason, StopReason::Met("все прошли".into()));
    assert_eq!(ended.to_string(), "Цель достигнута: все прошли");
    assert!(!s.has_goal() && !pace.goal_offered());
    assert_eq!(s.next_due(), None);
}

#[test]
fn a_goal_ends_at_the_limits_of_loops() {
    let limits = LoopLimits {
        max_loops: 1,
        max_runs: 2,
        max_age: 60 * MIN,
    };
    let mut s = Scheduler::new(limits, LoopPace::new());
    let t0 = Instant::now();
    goal(&mut s, "x", t0);
    start(&mut s, t0);
    assert!(s.run_finished(RunOutcome::Completed, t0).is_empty());
    start(&mut s, t0);
    let ended = s.run_finished(RunOutcome::Completed, t0).remove(0);
    assert_eq!(ended.reason, StopReason::MaxRuns(2));
    assert_eq!(
        ended.to_string(),
        "Цель снята: сделано ходов: 2 (предел [loop] max_runs), условие не выполнено."
    );

    goal(&mut s, "x", t0);
    let (run, stopped) = s.take_due(t0 + 60 * MIN, None);
    assert_eq!((run, &stopped[0].reason), (None, &StopReason::MaxAge(1)));

    goal(&mut s, "x", t0);
    let (run, stopped) = s.take_due(t0, over_budget(Some(98.0), None, 97));
    assert_eq!((run, &stopped[0].reason), (None, &StopReason::Budget(97)));
    assert!(stopped[0].to_string().starts_with("Цель снята: "));
    assert!(!s.has_goal());
}

/// An interrupted or failed turn of the goal ends it, and so does an interrupted turn of the user.
#[test]
fn an_interruption_ends_the_goal() {
    let (mut s, _, t0) = sched();
    for outcome in [RunOutcome::Interrupted, RunOutcome::Failed] {
        goal(&mut s, "x", t0);
        start(&mut s, t0);
        assert!(!s.run_finished(outcome, t0).is_empty());
        assert!(!s.has_goal());
    }
    goal(&mut s, "x", t0);
    assert!(s.run_finished(RunOutcome::Completed, t0).is_empty());
    assert!(s.run_finished(RunOutcome::Failed, t0).is_empty());
    let ended = s.run_finished(RunOutcome::Interrupted, t0).remove(0);
    assert_eq!(ended.to_string(), "Цель снята: ход прерван.");
}

/// `/goal stop` during a turn: what that turn reports later does not count, also for a new goal.
#[test]
fn a_goal_is_stopped_and_replaced() {
    let (mut s, pace, t0) = sched();
    assert_eq!(s.goal_command(GoalCommand::Stop, t0), text::NO_GOAL);
    assert_eq!(s.goal_command(GoalCommand::Show, t0), text::NO_GOAL);
    goal(&mut s, "a", t0);
    start(&mut s, t0);
    let stopped = s.goal_command(GoalCommand::Stop, t0);
    assert!(
        stopped.starts_with("Цель снята: по команде. Начатый ход"),
        "{stopped}"
    );
    goal(&mut s, "b", t0);
    assert!(pace.decide(check(true, "a")));
    assert_eq!(s.take_due(t0, None).0, None, "the old turn still runs");
    assert!(s.run_finished(RunOutcome::Completed, t0).is_empty());
    assert_eq!(start(&mut s, t0).task, "b");
    assert!(s.run_finished(RunOutcome::Completed, t0).is_empty());
    assert!(goal(&mut s, "c", t0).ends_with("Прежняя цель снята."));
    assert_eq!(start(&mut s, t0).task, "c");
}

/// The goal is not one of the loops: neither counted nor listed nor stopped with them.
#[test]
fn a_goal_and_loops_live_side_by_side() {
    let (mut s, pace, t0) = sched();
    goal(&mut s, "x", t0);
    assert_eq!(s.stop(LoopTarget::All), Err(LoopError::NoLoops));
    assert_eq!(s.list_text(t0), "Циклов нет.");
    let view = s.view(t0).unwrap();
    assert_eq!((view.brief, view.rows.len()), (None, 0));
    let row = ("ход 1 из 50".to_owned(), "ход 1 из 50  x".to_owned());
    assert_eq!(view.goal, Some(row));
    s.create(Some(5 * MIN), "y", t0).unwrap();
    assert_eq!(
        s.status_text(t0).as_deref(),
        Some("цель: ход 1 из 50 · цикл: 1, через 0:00")
    );
    assert!(!pace.offered());
    assert_eq!(s.stop(LoopTarget::Only).unwrap().len(), 1);
    assert!(s.has_goal());
}

/// "No" at a limit ends the goal in its own turn, in one of the user's and in a loop's; the loop
/// goes on. A condition reported as met before it is met.
#[test]
fn a_refusal_ends_the_goal_and_no_loop() {
    let notice = "Цель снята: вы не разрешили продолжать ход.";
    let (mut s, pace, t0) = sched();
    for own in [true, false] {
        goal(&mut s, "x", t0);
        if own {
            start(&mut s, t0);
        }
        let ended = s.run_finished(RunOutcome::Refused, t0);
        assert_eq!(ended.len(), 1, "{own}");
        assert_eq!(ended[0].to_string(), notice, "{own}");
        assert!(!s.has_goal() && s.next_due().is_none(), "{own}");
    }
    s.create(Some(MIN), "y", t0).unwrap();
    goal(&mut s, "x", t0);
    assert!(start(&mut s, t0).goal.is_none());
    let ended = s.run_finished(RunOutcome::Refused, t0);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].to_string(), notice);
    assert_eq!(s.next_due(), Some(t0 + MIN), "the loop goes on");

    goal(&mut s, "x", t0);
    start(&mut s, t0);
    assert!(pace.decide(check(true, "готово")));
    let ended = s.run_finished(RunOutcome::Refused, t0);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].reason, StopReason::Met("готово".into()));
}

#[test]
fn an_interrupted_loop_run_ends_the_goal_too() {
    let (mut s, _, t0) = sched();
    s.create(Some(MIN), "y", t0).unwrap();
    goal(&mut s, "x", t0);
    assert!(start(&mut s, t0).goal.is_none());
    let ended = s.run_finished(RunOutcome::Interrupted, t0);
    let notices: Vec<String> = ended.iter().map(ToString::to_string).collect();
    assert_eq!(
        notices,
        [
            "Цикл 1 остановлен: ход прерван.",
            "Цель снята: ход прерван."
        ]
    );
    assert!(s.is_empty());
}

/// A report or a tool call in between starts the count again.
#[test]
fn three_turns_in_a_row_that_did_nothing_end_the_goal() {
    let (mut s, pace, t0) = sched();
    goal(&mut s, "x", t0);
    let mut turn = |outcome, report: bool| {
        start(&mut s, t0);
        if report {
            assert!(pace.decide(check(false, "рано")));
        }
        s.run_finished(outcome, t0)
    };
    for (outcome, report) in [
        (RunOutcome::Idle, false),
        (RunOutcome::Idle, false),
        (RunOutcome::Completed, false),
        (RunOutcome::Idle, false),
        (RunOutcome::Idle, false),
        (RunOutcome::Idle, true),
        (RunOutcome::Idle, false),
        (RunOutcome::Idle, false),
    ] {
        assert!(turn(outcome, report).is_empty());
    }
    let ended = turn(RunOutcome::Idle, false);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].reason, StopReason::Idle(3));
    let notice = ended[0].to_string();
    assert!(notice.starts_with("Цель снята: 3 хода подряд"), "{notice}");
    assert!(notice.ends_with("/goal <условие>."), "{notice}");
}

#[test]
fn the_outcome_is_read_from_the_event() {
    let completed = |denied_calls, executed_calls, stopped_by_user| {
        RunOutcome::of(&Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls,
            executed_calls,
            stopped_by_user,
        })
    };
    assert_eq!(completed(0, 0, false), Some(RunOutcome::Idle));
    assert_eq!(completed(1, 0, false), Some(RunOutcome::Completed));
    assert_eq!(completed(0, 1, false), Some(RunOutcome::Completed));
    assert_eq!(completed(0, 1, true), Some(RunOutcome::Refused));
}
