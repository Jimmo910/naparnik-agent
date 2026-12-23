//! What the user reads about background commands (Russian).

use std::time::Duration;

use crate::display::{paragraph, sanitize};
use crate::loops::duration;

/// Characters of a command, and of a line of output, in `/ps`.
const COMMAND_CHARS: usize = 80;
const LINE_CHARS: usize = 160;

pub(super) const PS_USAGE: &str =
    "Фоновые команды: /ps - список, /ps stop <номер> или /ps stop all - остановить";
pub(super) const NONE: &str = "Фоновых команд нет.";
const RUNS: &str = "работает";

fn one_line(text: &str, max: usize) -> String {
    paragraph(&sanitize(text), max)
}

pub(super) fn list(rows: &[String]) -> String {
    format!("Фоновые команды:\n{}", rows.join("\n"))
}

/// `end`: `exit code: 0`; `None`: it runs.
pub(super) fn row(
    id: u32,
    end: Option<&str>,
    time: Duration,
    command: &str,
    tail: &[&str],
) -> String {
    let mut out = format!(
        "  {id}  {}, {}  {}",
        end.unwrap_or(RUNS),
        duration(time),
        one_line(command, COMMAND_CHARS)
    );
    for line in tail {
        out.push_str("\n     ");
        out.push_str(&one_line(line, LINE_CHARS));
    }
    out
}

/// `end`: `exit code: 0`; `None`: the user stopped it.
pub(super) fn ended(id: u32, end: Option<&str>, command: &str) -> String {
    let command = one_line(command, COMMAND_CHARS);
    match end {
        Some(end) => format!("фоновая команда {id} закончилась ({end}): {command}"),
        None => format!("фоновая команда {id} остановлена: {command}"),
    }
}

/// The answer to `/ps stop`; `asked`: the id, `None` for all.
pub(super) fn stopping(asked: Option<u32>, stopped: &[u32]) -> String {
    match (asked, stopped) {
        (Some(id), []) => format!("Фоновая команда {id} не работает (/ps - список)."),
        (None, []) => "Работающих фоновых команд нет.".to_owned(),
        (_, stopped) => {
            let ids: Vec<String> = stopped.iter().map(u32::to_string).collect();
            format!("Останавливаю фоновые команды: {}.", ids.join(", "))
        }
    }
}

pub(super) fn status(running: usize) -> String {
    format!("в фоне: {running}")
}

/// `/new` and `/resume` stopped that many.
pub(super) fn stopped_with_session(count: usize) -> String {
    format!("Фоновые команды остановлены: {count}.")
}
