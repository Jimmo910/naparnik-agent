//! Tool activity: one line per call, `⠋ name summary` with a spinner while it runs and
//! `● name summary ✓` (or the failure) once it is done, with details under it: the diff of an
//! edit (at most [`MAX_DIFF_LINES`] lines), the last [`COMMAND_TAIL`] output lines of a command
//! (live from `ToolOutputDelta` while it runs), the first line of an error. Consecutive finished
//! reads of the same tool are grouped into one line. Calls leave the live panel for the history
//! in call order, once they and every call before them are done.

use std::collections::VecDeque;

use naparnik_core::display::{diff, sanitize};
use naparnik_core::protocol::{CallStatus, Event, ToolKind};
use naparnik_core::server_tools;
use naparnik_core::slash::SHELL_CALL;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

mod command_result;

use self::command_result::{command_result, whole_result};
use super::history::LayoutHistoryLine;
use super::lines::{truncate, truncate_keeping_end, wrap};
use super::{App, AppEffect};
use crate::text;
use crate::theme::Theme;

/// Lines of a diff shown before "ещё N строк".
pub const MAX_DIFF_LINES: usize = 40;
/// Output lines of a command shown under it.
pub const COMMAND_TAIL: usize = 5;
/// Bytes kept of each output line (the end of it), the unfinished one included: a command that
/// writes megabytes without a line break must not grow the app's memory.
pub const OUTPUT_LINE_BYTES: usize = 4096;
/// Spinner frames, advanced by ticks.
pub const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Tools whose calls only read; finished ones in a row are grouped.
const READ_TOOLS: [&str; 4] = ["read_file", "list_dir", "glob", "grep"];
const COMMAND_TOOL: &str = "run_command";
/// Its live output is the progress of the agent, its preview starts with the outcome.
const AGENT_TOOL: &str = "run_agent";
/// The user's answer is what their calls came to.
const ASKING_TOOLS: [&str; 2] = ["ask_user", "present_plan"];
/// Shown by the plan panel instead of a tool line.
const PLAN_TOOL: &str = "update_plan";

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Running,
    Done(CallStatus),
    /// The call named a file or directory that does not exist: neither success nor failure.
    Missing,
    /// The turn ended before the call did.
    Interrupted,
}

/// The last lines of a command's output, as a terminal would show them: `\r` starts the line
/// over (progress bars), control characters are escaped. Each line keeps its last
/// [`OUTPUT_LINE_BYTES`].
#[derive(Debug, Clone, Default)]
pub(crate) struct OutputTail {
    lines: VecDeque<String>,
    partial: String,
    seen: bool,
}

impl OutputTail {
    pub(crate) fn push(&mut self, text: &str) {
        self.seen = true;
        let mut parts = text.split('\n').peekable();
        while let Some(part) = parts.next() {
            let part = part.strip_suffix('\r').unwrap_or(part);
            match part.rfind('\r') {
                Some(i) => {
                    self.partial.clear();
                    self.partial.push_str(line_end(&part[i + 1..]));
                }
                None => self.partial.push_str(line_end(part)),
            }
            let start = self.partial.len() - line_end(&self.partial).len();
            self.partial.drain(..start);
            if parts.peek().is_some() {
                self.lines.push_back(std::mem::take(&mut self.partial));
                if self.lines.len() > COMMAND_TAIL {
                    self.lines.pop_front();
                }
            }
        }
    }

    /// The last [`COMMAND_TAIL`] lines, an unfinished one included.
    pub(crate) fn last_lines(&self) -> Vec<String> {
        let mut all: Vec<String> = self.lines.iter().cloned().collect();
        if !self.partial.is_empty() {
            all.push(self.partial.clone());
        }
        let skip = all.len().saturating_sub(COMMAND_TAIL);
        all.into_iter()
            .skip(skip)
            .map(|l| sanitize(&l).into_owned())
            .collect()
    }
}

/// The last [`OUTPUT_LINE_BYTES`] of `text` (cut at a character boundary).
fn line_end(text: &str) -> &str {
    let cut = text.len().saturating_sub(OUTPUT_LINE_BYTES);
    let cut = (cut..=text.len())
        .find(|&i| text.is_char_boundary(i))
        .unwrap_or(text.len());
    &text[cut..]
}

#[derive(Debug, Clone)]
pub(crate) struct ToolEntry {
    call_id: String,
    name: String,
    /// A server call: after `accepted` it keeps running until its result arrives
    /// (`ServerToolResult`), whose summary is shown under it.
    server: bool,
    /// `name summary` as shown.
    label: String,
    state: State,
    preview: String,
    output: OutputTail,
}

impl ToolEntry {
    /// The first line of its result is shown under it.
    fn tells_result(&self) -> bool {
        self.server || self.name == AGENT_TOOL || ASKING_TOOLS.contains(&self.name.as_str())
    }

    fn is_read_ok(&self) -> bool {
        READ_TOOLS.contains(&self.name.as_str()) && self.state == State::Done(CallStatus::Ok)
    }
}

/// `name summary`; server-tool summaries already start with the name.
fn label(name: &str, summary: &str) -> String {
    let summary = sanitize(summary);
    if summary.is_empty() || summary == name {
        name.to_owned()
    } else if summary.starts_with(&format!("{name} ")) {
        summary.into_owned()
    } else {
        format!("{name} {summary}")
    }
}

fn finished_state(status: CallStatus, missing: bool) -> State {
    if missing {
        State::Missing
    } else {
        State::Done(status)
    }
}

/// The calls of the current turn not yet moved to the history.
#[derive(Debug, Clone, Default)]
pub(crate) struct ToolActivity {
    entries: Vec<ToolEntry>,
    /// A server tool being run by the server (`ServerToolProgress`).
    server_progress: Option<String>,
}

impl ToolActivity {
    pub(crate) fn start(&mut self, call_id: &str, name: &str, summary: &str, kind: ToolKind) {
        if name == PLAN_TOOL {
            return;
        }
        let server = kind == ToolKind::Server;
        let label = if server && !summary.trim().is_empty() {
            // `<display name>: <arguments>` from the engine.
            sanitize(summary).into_owned()
        } else if server {
            sanitize(server_tools::display_name(name)).into_owned()
        } else {
            label(name, summary)
        };
        self.entries.push(ToolEntry {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            server,
            label,
            state: State::Running,
            preview: String::new(),
            output: OutputTail::default(),
        });
    }

    pub(crate) fn output(&mut self, call_id: &str, text: &str) {
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|e| e.call_id == call_id && e.state == State::Running)
        {
            entry.output.push(text);
        }
    }

    pub(crate) fn finish(
        &mut self,
        call_id: &str,
        status: CallStatus,
        missing: bool,
        preview: &str,
    ) {
        self.server_progress = None;
        if let Some(entry) = self.entries.iter_mut().find(|e| e.call_id == call_id) {
            if entry.server && status == CallStatus::Accepted {
                // Runs on the server now; done when its result comes.
                return;
            }
            entry.state = finished_state(status, missing);
            entry.preview = preview.to_owned();
        }
    }

    /// The result of a server call: its line is done, with the summary under it. A result
    /// without a line of this turn gets one of its own.
    pub(crate) fn server_result(
        &mut self,
        call_id: &str,
        name: &str,
        status: CallStatus,
        summary: &str,
    ) {
        self.server_progress = None;
        match self
            .entries
            .iter_mut()
            .find(|e| e.call_id == call_id && e.server)
        {
            Some(entry) => {
                entry.state = State::Done(status);
                entry.preview = summary.to_owned();
            }
            None => self.entries.push(ToolEntry {
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                server: true,
                label: sanitize(server_tools::display_name(name)).into_owned(),
                state: State::Done(status),
                preview: summary.to_owned(),
                output: OutputTail::default(),
            }),
        }
    }

    /// A server tool runs. No extra line when its call's own line is already spinning.
    pub(crate) fn server_progress(&mut self, name: &str) {
        let shown = self
            .entries
            .iter()
            .any(|e| e.server && e.name == name && e.state == State::Running);
        self.server_progress =
            (!shown).then(|| sanitize(server_tools::display_name(name)).into_owned());
    }

    /// The tool a question of the call `call_id` is about. `None` for a question a running agent
    /// passes on: its summary is not the one of the `run_agent` call.
    pub(crate) fn asker(&self, call_id: Option<&str>, summary: &str) -> Option<&str> {
        self.entries
            .iter()
            .rfind(|e| Some(e.call_id.as_str()) == call_id)
            .filter(|e| e.name != AGENT_TOOL || e.label == label(AGENT_TOOL, summary))
            .map(|e| e.name.as_str())
    }

    pub(crate) fn is_running(&self) -> bool {
        self.server_progress.is_some() || self.entries.iter().any(|e| e.state == State::Running)
    }

    /// The user's own `!` command runs.
    pub(crate) fn shell_running(&self) -> bool {
        let shell = |e: &ToolEntry| e.name == SHELL_CALL && e.state == State::Running;
        self.entries.iter().any(shell)
    }

    pub(crate) fn agents_running(&self) -> bool {
        let agent = |e: &ToolEntry| e.name == AGENT_TOOL && e.state == State::Running;
        self.entries.iter().any(agent)
    }

    /// History lines of the calls that are done and have no running call before them.
    pub(crate) fn take_finished(&mut self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        let done = self
            .entries
            .iter()
            .take_while(|e| e.state != State::Running)
            .count();
        let taken: Vec<ToolEntry> = self.entries.drain(..done).collect();
        render_entries(&taken, width, theme, 0)
    }

    /// At the end of the turn: everything, calls still running marked interrupted.
    pub(crate) fn take_all(&mut self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        self.server_progress = None;
        for entry in &mut self.entries {
            if entry.state == State::Running {
                // A server call without a result was still accepted.
                entry.state = if entry.server {
                    State::Done(CallStatus::Accepted)
                } else {
                    State::Interrupted
                };
            }
        }
        let taken = std::mem::take(&mut self.entries);
        render_entries(&taken, width, theme, 0)
    }

    /// The live panel: the calls not yet in the history, then the server progress line.
    pub(crate) fn live_lines(
        &self,
        width: u16,
        theme: Theme,
        spinner: usize,
    ) -> Vec<Line<'static>> {
        let mut out = render_entries(&self.entries, width, theme, spinner);
        if let Some(name) = &self.server_progress {
            out.push(truncate(
                Line::from(vec![
                    Span::styled(format!("{} ", spinner_frame(spinner)), theme.accent()),
                    Span::raw(format!("{} {name}", text::SERVER_TOOL_RUNNING)),
                ]),
                width,
            ));
        }
        out
    }
}

impl App {
    /// The end of a client call (`event`: [`Event::ToolCallFinished`]).
    pub(super) fn on_call_finished(&mut self, event: Event, fx: &mut Vec<AppEffect>) {
        if let Event::ToolCallFinished {
            call_id,
            status,
            output_preview,
            missing,
        } = event
        {
            self.tools
                .finish(&call_id, status, missing, &output_preview);
            self.flush_tools(fx);
        }
    }
}

pub(crate) fn spinner_frame(n: usize) -> &'static str {
    SPINNER[n % SPINNER.len()]
}

/// Lines of `entries`; finished reads of the same tool in a row share one line.
fn render_entries(
    entries: &[ToolEntry],
    width: u16,
    theme: Theme,
    spinner: usize,
) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let entry = &entries[i];
        let group = if entry.is_read_ok() {
            entries[i..]
                .iter()
                .take_while(|e| e.is_read_ok() && e.name == entry.name)
                .count()
        } else {
            1
        };
        if group > 1 {
            let prefix = format!("{} ", entry.name);
            let targets: Vec<&str> = entries[i..i + group]
                .iter()
                .map(|e| e.label.strip_prefix(&prefix).unwrap_or(&e.label))
                .collect();
            let label = format!("{} ×{group}: {}", entry.name, targets.join(", "));
            out.push(header(
                &label,
                &State::Done(CallStatus::Ok),
                width,
                theme,
                spinner,
            ));
        } else {
            out.push(header(&entry.label, &entry.state, width, theme, spinner));
            out.extend(entry_details(entry, width, theme));
        }
        i += group;
    }
    out
}

fn header(label: &str, state: &State, width: u16, theme: Theme, spinner: usize) -> Line<'static> {
    let mut spans = Vec::new();
    match state {
        State::Running => {
            spans.push(Span::styled(
                format!("{} ", spinner_frame(spinner)),
                theme.accent(),
            ));
            spans.push(Span::raw(label.to_owned()));
        }
        State::Done(status) => {
            let (mark_style, mark) = match status {
                CallStatus::Ok | CallStatus::Accepted => (theme.ok(), "✓".to_owned()),
                CallStatus::Error => (theme.error(), "✗".to_owned()),
                CallStatus::Timeout => (theme.error(), format!("✗ {}", text::TOOL_TIMEOUT)),
                CallStatus::Rejected => (theme.error(), format!("✗ {}", text::TOOL_REJECTED)),
            };
            let bullet = if matches!(status, CallStatus::Ok | CallStatus::Accepted) {
                theme.ok()
            } else {
                theme.error()
            };
            spans.push(Span::styled("● ", bullet));
            spans.push(Span::raw(label.to_owned()));
            spans.push(Span::styled(format!(" {mark}"), mark_style));
        }
        State::Missing => spans.extend(quiet_header(label, text::TOOL_MISSING, theme)),
        State::Interrupted => spans.extend(quiet_header(label, text::TOOL_INTERRUPTED, theme)),
    }
    fit_header(Line::from(spans), state, width)
}

/// A header cut to `width`: once the call is over, its last span is the mark and stays.
fn fit_header(line: Line<'static>, state: &State, width: u16) -> Line<'static> {
    if *state == State::Running {
        truncate(line, width)
    } else {
        truncate_keeping_end(line, width)
    }
}

/// The header of a call that ended neither well nor badly: all in the dim style but the label.
fn quiet_header(label: &str, word: &str, theme: Theme) -> [Span<'static>; 3] {
    [
        Span::styled("● ", theme.dim()),
        Span::raw(label.to_owned()),
        Span::styled(format!(" {word}"), theme.dim()),
    ]
}

/// Classify rows produced by `indent` while retaining the first prefix and its style.
/// Tool headers have their own leading status spans, never one of these prefixes.
pub(super) fn history_indentation(line: Line<'static>) -> LayoutHistoryLine {
    let continuation = line
        .spans
        .first()
        .map_or(0, |span| match span.content.as_ref() {
            "  ⎿ " | "    " => 4,
            _ => 0,
        });
    LayoutHistoryLine {
        line,
        continuation,
        truncate: continuation == 0,
    }
}

/// Indented detail lines under a call (`⎿` before the first).
fn indent(lines: Vec<Line<'static>>, width: u16) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(4).max(1);
    let mut out = Vec::new();
    for (n, line) in lines.into_iter().enumerate() {
        for (m, part) in wrap(line, inner).into_iter().enumerate() {
            let lead = if n == 0 && m == 0 { "  ⎿ " } else { "    " };
            let mut spans = vec![Span::raw(lead)];
            spans.extend(part.spans);
            out.push(Line::from(spans));
        }
    }
    out
}

/// The lines under a call; the user's own command shows its whole result, not its end.
fn entry_details(entry: &ToolEntry, width: u16, theme: Theme) -> Vec<Line<'static>> {
    if entry.name != SHELL_CALL {
        return details(entry, width, theme);
    }
    let lines = if entry.state == State::Running {
        output_lines(&entry.output, theme)
    } else {
        whole_result(entry, theme)
    };
    indent(lines, width)
}

fn details(entry: &ToolEntry, width: u16, theme: Theme) -> Vec<Line<'static>> {
    let lines = match &entry.state {
        State::Running if [COMMAND_TOOL, AGENT_TOOL].contains(&entry.name.as_str()) => {
            output_lines(&entry.output, theme)
        }
        State::Running | State::Interrupted => Vec::new(),
        State::Missing => dim_first_line(&entry.preview, theme),
        State::Done(CallStatus::Ok) if diff::file_edit(&entry.name) => {
            diff_lines(&entry.preview, theme)
        }
        State::Done(CallStatus::Ok) if entry.name == COMMAND_TOOL => command_result(entry, theme),
        State::Done(CallStatus::Ok) if entry.tells_result() => {
            dim_first_line(&entry.preview, theme)
        }
        State::Done(CallStatus::Ok | CallStatus::Accepted) => Vec::new(),
        State::Done(_) if entry.name == COMMAND_TOOL => command_result(entry, theme),
        State::Done(_) => first_line(&entry.preview)
            .map(|l| vec![Line::from(Span::styled(l, theme.error()))])
            .unwrap_or_default(),
    };
    indent(lines, width)
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .find(|l| !l.trim().is_empty())
        .map(|l| sanitize(l).into_owned())
}

fn dim_first_line(text: &str, theme: Theme) -> Vec<Line<'static>> {
    first_line(text)
        .map(|l| vec![Line::from(Span::styled(l, theme.dim()))])
        .unwrap_or_default()
}

fn output_lines(output: &OutputTail, theme: Theme) -> Vec<Line<'static>> {
    output
        .last_lines()
        .into_iter()
        .map(|l| Line::from(Span::styled(l, theme.dim())))
        .collect()
}

/// The colour of a line of a unified diff, by its kind.
pub(crate) fn diff_style(line: &str, theme: Theme) -> Style {
    if line.starts_with("+++") || line.starts_with("---") {
        theme.bold()
    } else if line.starts_with('+') {
        theme.added()
    } else if line.starts_with('-') {
        theme.removed()
    } else if line.starts_with("@@") {
        theme.accent()
    } else {
        theme.dim()
    }
}

/// A unified diff colored by line kind, cut to [`MAX_DIFF_LINES`] lines.
pub(crate) fn diff_lines(diff: &str, theme: Theme) -> Vec<Line<'static>> {
    diff_lines_within(diff, theme, MAX_DIFF_LINES + 1)
}

/// [`diff_lines`] in at most `rows` lines (the "ещё N строк" line included) and never more than
/// [`MAX_DIFF_LINES`] lines of the diff; nothing when `rows` is 0.
pub(crate) fn diff_lines_within(diff: &str, theme: Theme, rows: usize) -> Vec<Line<'static>> {
    let all: Vec<&str> = diff.lines().collect();
    let shown = if all.len() <= rows.min(MAX_DIFF_LINES) {
        all.len()
    } else {
        rows.saturating_sub(1).min(MAX_DIFF_LINES)
    };
    if rows == 0 {
        return Vec::new();
    }
    let mut out: Vec<Line<'static>> = all
        .iter()
        .take(shown)
        .map(|line| {
            if let Some(n) = diff::notice_count(line) {
                return Line::from(Span::styled(diff::warning(n), theme.warning()));
            }
            Line::from(Span::styled(
                sanitize(line).into_owned(),
                diff_style(line, theme),
            ))
        })
        .collect();
    if all.len() > shown {
        out.push(Line::from(Span::styled(
            text::more_lines(all.len() - shown),
            theme.dim(),
        )));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_history_translates_only_the_unsigned_notice() {
        let note = diff::notice(2, &[3, 6]);
        let shown = diff_lines(&format!("+{note}\n{note}"), Theme::default());
        assert_eq!(shown[0].to_string(), format!("+{note}"));
        assert_eq!(shown[1].to_string(), "Строк со скрытыми правками: 2");
    }

    #[test]
    fn carriage_returns_restart_the_line_and_only_the_tail_is_kept() {
        let mut tail = OutputTail::default();
        tail.push("1\n2\n3\n");
        tail.push("4\n5\n6\n10%\r50%");
        tail.push("\r100%\r\n7");
        assert_eq!(tail.last_lines(), ["4", "5", "6", "100%", "7"]);
    }

    /// 5 MB without a line break keep a few KiB, in one piece or in chunks; a finished
    /// line keeps its end too.
    #[test]
    fn a_huge_line_keeps_only_its_end() {
        let five_mb = "ж".repeat(5 * 1024 * 1024 / 2 - 1) + "конец";
        let mut tail = OutputTail::default();
        tail.push(&five_mb);
        assert!(
            tail.partial.len() <= OUTPUT_LINE_BYTES,
            "{}",
            tail.partial.len()
        );
        assert!(tail.partial.ends_with("конец"));
        let mut chunked = OutputTail::default();
        let chunk = "x".repeat(64 * 1024);
        for _ in 0..80 {
            chunked.push(&chunk);
            assert!(chunked.partial.len() <= OUTPUT_LINE_BYTES);
        }
        chunked.push("ё\nдальше");
        assert!(chunked.lines.iter().all(|l| l.len() <= OUTPUT_LINE_BYTES));
        assert!(chunked.lines[0].ends_with("xё"));
        assert_eq!(chunked.partial, "дальше");
        let shown = chunked.last_lines();
        assert_eq!(shown.len(), 2);
        assert!(shown[0].len() <= OUTPUT_LINE_BYTES);
    }
}
