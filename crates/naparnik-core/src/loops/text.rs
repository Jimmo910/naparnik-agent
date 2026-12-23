//! User-facing strings of `/loop` and `/goal` (Russian). The instruction blocks go to the model:
//! `model_text.rs`.

use std::time::Duration;

use super::{LastCheck, LoopError, StopReason};

pub(super) const NO_LOOPS: &str = "Циклов нет.";
pub(super) const LIST_TITLE: &str = "Циклы:";
pub(crate) const CMD_LOOP_ARGS: &str = "[интервал] <задача>";
pub(crate) const CMD_LOOP: &str =
    "повторять задачу (без интервала - по решению модели); /loop list, /loop stop <номер|all>";
pub(crate) const CMD_GOAL_ARGS: &str = "<условие>";
pub(crate) const CMD_GOAL: &str =
    "работать, пока условие не выполнено; /goal - состояние, /goal stop - снять";
/// `stop` typed with the Russian layout on.
pub(super) const STOP_IN_RUSSIAN_LAYOUT: &str = "ыещз";
pub(super) const NO_GOAL: &str = "Цели нет. Поставить: /goal <условие>";
pub(super) const GOAL_TURN_GOES_ON: &str = "Начатый ход дойдёт до конца; прервать: Esc или Ctrl+C.";
const SELF_PACED: &str = "сам";
const RUNNING_NOW: &str = "идёт сейчас";
/// The task in lists is cut to this many characters.
const TASK_CHARS: usize = 60;

/// `1 ч 30 мин`, `5 мин`, `45 с`.
pub(crate) fn interval(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(format!("{h} ч"));
    }
    if m > 0 {
        parts.push(format!("{m} мин"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(format!("{s} с"));
    }
    parts.join(" ")
}

/// `4:12`, `1:02:03`.
pub(super) fn countdown(d: Duration) -> String {
    let secs = d.as_secs();
    let (h, m, s) = (secs / 3600, secs % 3600 / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The first line of the task, at most [`TASK_CHARS`] characters.
pub(super) fn cut(task: &str) -> String {
    let line = task.lines().next().unwrap_or_default();
    match line.char_indices().nth(TASK_CHARS) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None if line.len() < task.trim_end().len() => format!("{line}…"),
        None => line.to_owned(),
    }
}

/// The mark of a run's message in the transcript.
pub(super) fn run_mark(number: usize, run: u32) -> String {
    format!("[цикл {number}, повтор {run}]")
}

/// The mark of a goal's turn in the transcript.
pub(super) fn goal_mark(run: u32) -> String {
    format!("[цель, ход {run}]")
}

pub(super) fn goal_created(condition: &str, replaced: bool) -> String {
    let before = if replaced {
        " Прежняя цель снята."
    } else {
        ""
    };
    format!(
        "Цель: {}. Работа идёт, пока условие не выполнено; остановить: /goal stop.{before}",
        cut(condition)
    )
}

/// `ход 3 из 50`.
pub(super) fn goal_brief(runs: u32, max: u32) -> String {
    format!("ход {} из {max}", runs.max(1))
}

/// The status line part: `цель: ход 3 из 50`.
pub(super) fn goal_status(brief: &str) -> String {
    format!("цель: {brief}")
}

/// What `/goal` prints.
pub(super) fn goal_state(
    condition: &str,
    (runs, max): (u32, u32),
    age: Duration,
    check: &LastCheck,
) -> String {
    let check = match check {
        LastCheck::None => "ещё не было".to_owned(),
        LastCheck::Unclear => "модель не сообщила итог, условие считается невыполненным".to_owned(),
        LastCheck::NotMet(why) if why.is_empty() => "условие не выполнено".to_owned(),
        LastCheck::NotMet(why) => format!("условие не выполнено: {why}"),
    };
    format!(
        "Цель: {condition}\n  {}, прошло {}\n  последняя проверка: {check}",
        goal_brief(runs, max),
        interval(Duration::from_secs(age.as_secs()))
    )
}

pub(super) fn created(number: usize, every: Option<Duration>) -> String {
    match every {
        Some(every) => format!("Цикл {number}: каждые {}.", interval(every)),
        None => format!("Цикл {number}: модель сама решает, когда повторить."),
    }
}

/// A line of `/loop list`.
pub(super) fn row(
    number: usize,
    every: Option<Duration>,
    runs: u32,
    next: Option<Duration>,
    task: &str,
) -> String {
    let every = every.map_or_else(
        || SELF_PACED.to_owned(),
        |d| format!("каждые {}", interval(d)),
    );
    let next = next.map_or_else(
        || RUNNING_NOW.to_owned(),
        |d| format!("через {}", countdown(d)),
    );
    format!(
        "{number}  {every}  повторов: {runs}  следующий: {next}  {}",
        cut(task)
    )
}

/// `2, через 4:12`.
pub(super) fn brief(count: usize, next: Option<Duration>) -> String {
    match next {
        Some(next) => format!("{count}, через {}", countdown(next)),
        None => count.to_string(),
    }
}

/// The status line part: `цикл: 2, через 4:12`.
pub(super) fn status(brief: &str) -> String {
    format!("цикл: {brief}")
}

pub(super) fn stopped(number: usize, reason: &StopReason) -> String {
    if let StopReason::Met(why) = reason {
        return match why.trim() {
            "" => "Цель достигнута.".to_owned(),
            why => format!("Цель достигнута: {why}"),
        };
    }
    let goal = number == 0;
    let why = match reason {
        StopReason::Command => "по команде".to_owned(),
        StopReason::Interrupted => "ход прерван".to_owned(),
        StopReason::Refused => "вы не разрешили продолжать ход".to_owned(),
        StopReason::Failed => "ход закончился ошибкой".to_owned(),
        StopReason::Idle(turns) => format!(
            "{turns} хода подряд без единого выполненного вызова инструмента и без проверки условия. \
             Прочитайте ответ модели, ответьте ей обычным сообщением и поставьте цель снова: \
             /goal <условие>"
        ),
        StopReason::MaxRuns(max) if goal => {
            format!("сделано ходов: {max} (предел [loop] max_runs), условие не выполнено")
        }
        StopReason::MaxAge(hours) if goal => {
            format!("работа идёт {hours} ч (предел [loop] max_age_hours), условие не выполнено")
        }
        StopReason::MaxRuns(max) => format!("сделано повторов: {max} (предел [loop] max_runs)"),
        StopReason::MaxAge(hours) => format!("цикл идёт {hours} ч (предел [loop] max_age_hours)"),
        StopReason::NoDecision => "модель не вызвала ни loop_next, ни loop_stop".to_owned(),
        StopReason::Model(why) | StopReason::Met(why) if why.trim().is_empty() => {
            "модель закончила цикл".to_owned()
        }
        StopReason::Model(why) | StopReason::Met(why) => {
            format!("модель закончила цикл: {}", why.trim())
        }
        StopReason::Budget(percent) => {
            format!("использование лимита ключа достигло {percent} % (budget.stop_percent)")
        }
    };
    if goal {
        return format!("Цель снята: {why}.");
    }
    format!("Цикл {number} остановлен: {why}.")
}

pub(super) fn error(e: &LoopError) -> String {
    const RANGE: &str = "допустимо от 1 минуты (1m) до 24 часов (24h)";
    match e {
        LoopError::BadInterval(w) => {
            format!("Неверный интервал {w}: примеры - 30m, 1h, 1h30m, 90 (минуты)")
        }
        LoopError::TooShort(w) => format!("Интервал {w} меньше минуты: {RANGE}"),
        LoopError::TooLong(w) => format!("Интервал {w} больше суток: {RANGE}"),
        LoopError::NoTask => {
            "Укажите задачу: /loop 5m <задача> или /loop <задача> (модель решает сама)".to_owned()
        }
        LoopError::Forbidden(name) => format!("Команду {name} нельзя повторять в цикле"),
        LoopError::UnknownTask(name) => format!("Неизвестная команда в задаче цикла: {name}"),
        LoopError::CommandNeedsInterval => {
            "Команду можно повторять только с интервалом: /loop 30m /status".to_owned()
        }
        LoopError::BadStop(w) => format!("Неверный номер цикла {w}: /loop stop <номер> или all"),
        LoopError::TooMany(max) => {
            format!("Уже {max} циклов: больше нельзя (настройка [loop] max_loops)")
        }
        LoopError::NoSuch(n) => format!("Нет цикла с номером {n}"),
        LoopError::NoLoops => NO_LOOPS.to_owned(),
        LoopError::Ambiguous(n) => {
            format!("Циклов {n}: укажите номер (/loop stop 2) или all")
        }
    }
}
