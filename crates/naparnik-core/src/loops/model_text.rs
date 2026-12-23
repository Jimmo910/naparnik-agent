//! The texts `/loop` and `/goal` send to the model (English): the instruction blocks of a self-paced
//! run and of a turn of the goal.

use super::LastCheck;

/// The message of a self-paced run: the task and what the model must do before it ends the turn.
pub(super) fn self_paced_message(task: &str, run: u32) -> String {
    format!(
        "{task}\n\n[This task runs in a loop, run {run}. Before you end the turn, call \
         loop_next(delay_seconds, reason) to be woken again in delay_seconds seconds (60 to 3600), \
         or loop_stop(reason) to end the loop. If you call neither, the loop stops.]"
    )
}

/// The message of a turn of the goal: the condition, what is known about it, and how to report.
pub(super) fn goal_message(condition: &str, run: u32, check: &LastCheck) -> String {
    let before = match check {
        LastCheck::None => String::new(),
        LastCheck::Unclear => {
            " The turn before ended without goal_check, so the goal counts as not met.".to_owned()
        }
        LastCheck::NotMet(reason) if reason.is_empty() => " Your last check: not met.".to_owned(),
        LastCheck::NotMet(reason) => format!(" Your last check: not met ({reason})."),
    };
    format!(
        "{condition}\n\n[This is a goal: work until the condition above is met, turn {run}.{before} \
         Before you end the turn, really check the condition (run the tests, read the files; do \
         not assume) and call goal_check(met, reason): met is true only if the whole condition \
         holds now, otherwise false with what is left to do. The next turn starts by itself until \
         the goal is met.]"
    )
}
