//! `/loop` arguments: the forms of the command and of the interval.

use std::fmt;
use std::time::Duration;

use super::text;
use crate::slash::{self, Command, McpCommand};
use crate::workmate::Catalog;

/// The shortest fixed interval.
pub const MIN_INTERVAL: Duration = Duration::from_secs(60);
/// The longest fixed interval.
pub const MAX_INTERVAL: Duration = Duration::from_secs(24 * 3600);

/// Which loops `/loop stop` stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopTarget {
    /// `/loop stop`: the only loop (an error when there are several).
    Only,
    Number(usize),
    All,
}

/// A parsed `/loop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopCommand {
    /// `/loop`, `/loop list`.
    List,
    Stop(LoopTarget),
    /// A new loop; `interval: None` - the model paces it.
    Start {
        interval: Option<Duration>,
        task: String,
    },
    /// The arguments are wrong; nothing happens but the message.
    Invalid(LoopError),
}

/// Why a loop is not created or stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoopError {
    /// Not an interval (`1h30`, `5mm`).
    BadInterval(String),
    TooShort(String),
    TooLong(String),
    NoTask,
    /// A command that may not run in a loop.
    Forbidden(&'static str),
    UnknownTask(String),
    /// A command task without an interval (only text can pace itself).
    CommandNeedsInterval,
    BadStop(String),
    /// `[loop] max_loops` reached.
    TooMany(usize),
    NoSuch(usize),
    NoLoops,
    /// `/loop stop` with this many loops.
    Ambiguous(usize),
}

impl fmt::Display for LoopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&text::error(self))
    }
}

impl std::error::Error for LoopError {}

/// The arguments after `/loop` (without `.workmate` commands).
pub fn parse_command(arg: &str) -> LoopCommand {
    parse_command_with(arg, &Catalog::default())
}

/// The arguments after `/loop`; a task may be a `.workmate` command or skill of `workmate`.
pub fn parse_command_with(arg: &str, workmate: &Catalog) -> LoopCommand {
    let arg = arg.trim();
    let (first, rest) = arg
        .split_once(char::is_whitespace)
        .map_or((arg, ""), |(first, rest)| (first, rest.trim()));
    match first {
        "" | "list" if rest.is_empty() => return LoopCommand::List,
        "stop" => return parse_stop(rest),
        _ => {}
    }
    let (interval, task) = match parse_interval(first) {
        Some(Ok(interval)) => (Some(interval), rest),
        Some(Err(e)) => return LoopCommand::Invalid(e),
        None => (None, arg),
    };
    match check_task(task, interval.is_some(), workmate) {
        Ok(()) => LoopCommand::Start {
            interval,
            task: task.to_owned(),
        },
        Err(e) => LoopCommand::Invalid(e),
    }
}

fn parse_stop(rest: &str) -> LoopCommand {
    match rest {
        "" => LoopCommand::Stop(LoopTarget::Only),
        "all" => LoopCommand::Stop(LoopTarget::All),
        number => match number.parse::<usize>() {
            Ok(n) if n > 0 => LoopCommand::Stop(LoopTarget::Number(n)),
            _ => LoopCommand::Invalid(LoopError::BadStop(number.to_owned())),
        },
    }
}

/// A task may be text or a slash command, except those that end or replace the session or the
/// loop itself; a command needs a fixed interval. A `.workmate` command or skill becomes a
/// message, like text.
fn check_task(task: &str, fixed: bool, workmate: &Catalog) -> Result<(), LoopError> {
    if task.is_empty() {
        return Err(LoopError::NoTask);
    }
    let Some(command) = slash::parse_with(task, workmate) else {
        return Ok(());
    };
    match &command {
        Command::Workmate(_) => Ok(()),
        Command::Unknown(name) => Err(LoopError::UnknownTask(name.clone())),
        Command::Loop(_)
        | Command::Goal(_)
        | Command::Btw(_)
        | Command::Quit
        | Command::New
        | Command::Resume(_)
        | Command::Rewind
        | Command::Fork
        | Command::Mode(_)
        | Command::Files(_)
        | Command::Find(_)
        | Command::Mouse
        | Command::Theme(_)
        | Command::Config(_)
        | Command::Finish
        | Command::Agents(_)
        | Command::Memory(_)
        | Command::AddDir(_)
        | Command::Research(_)
        | Command::Prompt(_)
        | Command::Mcp(Some(McpCommand::Login(_) | McpCommand::Logout(_)))
        | Command::Sessions => Err(LoopError::Forbidden(command.name().unwrap_or_default())),
        _ if !fixed => Err(LoopError::CommandNeedsInterval),
        _ => Ok(()),
    }
}

/// `None`: `word` is not an interval at all (it starts the task). Forms: `90` (minutes), `30s`,
/// `5m`, `1h`, `1h30m`; the value must be within [`MIN_INTERVAL`]..=[`MAX_INTERVAL`].
pub fn parse_interval(word: &str) -> Option<Result<Duration, LoopError>> {
    let interval_like = word.starts_with(|c: char| c.is_ascii_digit())
        && word
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b's' | b'm' | b'h'));
    if !interval_like {
        return None;
    }
    let seconds = if word.bytes().all(|b| b.is_ascii_digit()) {
        Some(digits(word).saturating_mul(60))
    } else {
        with_units(word)
    };
    let Some(seconds) = seconds else {
        return Some(Err(LoopError::BadInterval(word.to_owned())));
    };
    let interval = Duration::from_secs(seconds);
    Some(if interval < MIN_INTERVAL {
        Err(LoopError::TooShort(word.to_owned()))
    } else if interval > MAX_INTERVAL {
        Err(LoopError::TooLong(word.to_owned()))
    } else {
        Ok(interval)
    })
}

/// Decimal digits, saturating (a huge number is simply too long).
fn digits(word: &str) -> u64 {
    word.bytes().fold(0u64, |n, b| {
        n.saturating_mul(10).saturating_add(u64::from(b - b'0'))
    })
}

/// `1h30m` in seconds; `None` when a unit has no number or a number has no unit.
fn with_units(word: &str) -> Option<u64> {
    let mut total = 0u64;
    let mut number: Option<u64> = None;
    for b in word.bytes() {
        let unit = match b {
            b's' => 1,
            b'm' => 60,
            b'h' => 3600,
            digit => {
                let n = number.unwrap_or(0);
                number = Some(n.saturating_mul(10).saturating_add(u64::from(digit - b'0')));
                continue;
            }
        };
        total = total.saturating_add(number.take()?.saturating_mul(unit));
    }
    number.is_none().then_some(total)
}
