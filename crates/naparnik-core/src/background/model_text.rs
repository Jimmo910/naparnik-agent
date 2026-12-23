//! What the model reads about background commands (English).

use crate::display::paragraph;

/// Characters of a command that name it.
const COMMAND_CHARS: usize = 80;

pub(super) const STOPPED_BY_USER: &str = "exit code: none - stopped by the user";

/// `1 (npm run dev)`.
pub(super) fn entry(id: u32, command: &str) -> String {
    format!("{id} ({})", paragraph(command, COMMAND_CHARS))
}

pub(super) fn ended(id: u32, line: &str, command: &str) -> String {
    format!("[Background command {} ended: {line}]", entry(id, command))
}

/// The line in front of a part of a kept output: characters `from` to `to` of `total`.
pub(super) fn part(id: u32, command: &str, (from, to): (usize, usize), total: usize) -> String {
    let next = if to == total {
        "this is the end, one more call starts over"
    } else {
        "call again for the next part"
    };
    let name = entry(id, command);
    format!("[output {name}, characters {from}-{to} of {total}; {next}]")
}

/// In front of the part a search found.
pub(super) fn matches(count: usize) -> String {
    format!("[search matches in all: {count}; this part starts at the line of the next one]")
}

pub(super) fn not_found(id: u32, count: usize) -> String {
    format!("[search: no match from there on in output {id}; matches in all: {count}]")
}

pub(super) fn past_end(id: u32, total: usize) -> String {
    format!("[output {id} has {total} characters: offset is past its end]")
}

pub(super) fn running(list: &[String]) -> String {
    format!("Background commands running: {}.", list.join(", "))
}
