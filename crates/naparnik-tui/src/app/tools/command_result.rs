//! The result of a finished command under its call: of the model's (`run_command`) the end, of the
//! user's own (`!command`) all of it.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::CallStatus;
use ratatui::text::{Line, Span};

use super::{OutputTail, State, ToolEntry, output_lines};
use crate::theme::Theme;

/// `head`, the first result line of a finished command, tells of no failure. Without an exit code
/// it was left running in the background.
fn is_good(entry: &ToolEntry, head: &str) -> bool {
    let good = head.ends_with(": 0") || !head.starts_with("exit code");
    entry.state == State::Done(CallStatus::Ok) && good
}

/// A finished command: its first result line (`exit code: N`) and the last output lines (the
/// live ones, or the end of the preview when none came).
pub(super) fn command_result(entry: &ToolEntry, theme: Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut preview = entry.preview.lines();
    if let Some(head) = preview.next() {
        let style = if is_good(entry, head) {
            theme.dim()
        } else {
            theme.error()
        };
        lines.push(Line::from(Span::styled(sanitize(head).into_owned(), style)));
    }
    let tail = if entry.output.seen {
        entry.output.clone()
    } else {
        let mut tail = OutputTail::default();
        let rest: Vec<&str> = preview.collect();
        tail.push(&rest.join("\n"));
        tail
    };
    lines.extend(output_lines(&tail, theme));
    lines
}

/// The user's own command: its whole result, as they asked to see it; the first line
/// (`exit code: N`) stands out unless the code is 0.
pub(super) fn whole_result(entry: &ToolEntry, theme: Theme) -> Vec<Line<'static>> {
    let lines = entry.preview.lines().enumerate();
    lines
        .map(|(n, line)| {
            let style = if n == 0 && !is_good(entry, line) {
                theme.error()
            } else {
                theme.dim()
            };
            // As a terminal shows a progress bar: what follows the last `\r`.
            let shown = line.rsplit('\r').next().unwrap_or_default();
            Line::from(Span::styled(sanitize(shown).into_owned(), style))
        })
        .collect()
}
