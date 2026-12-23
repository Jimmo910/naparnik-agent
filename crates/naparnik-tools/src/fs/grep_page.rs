//! What `grep` prints from the files that have matches: the matching lines, the file names or the
//! counts, from `offset` on. A long result is cut at its end by whole lines and then names the
//! `offset` to go on from. It has to fit `max_output_chars` with that line, or the engine would
//! cut the middle out of it.

use std::fs;
use std::path::{Path, PathBuf};

use naparnik_core::tool::{ToolContext, ToolOutput};
use regex::Regex;

use super::encoding::decode;
use super::{MAX_GREP_LINES, cut_line, split_lines};
use crate::model_text;

/// Files larger than this are not searched.
const MAX_GREP_FILE_BYTES: u64 = 20 * 1024 * 1024;
/// Longest line shown whole, in characters.
const MAX_GREP_LINE_CHARS: usize = 500;

/// The `output_mode` of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Content,
    Files,
    Count,
}

impl Mode {
    /// The mode named by the argument; matching lines when it is absent.
    pub(super) fn parse(name: Option<&str>) -> Result<Self, String> {
        match name {
            None | Some("content") => Ok(Self::Content),
            Some("files") => Ok(Self::Files),
            Some("count") => Ok(Self::Count),
            Some(_) => Err(model_text::BAD_OUTPUT_MODE.to_owned()),
        }
    }

    /// What `offset` counts in this mode.
    fn unit(self) -> &'static str {
        match self {
            Self::Content => model_text::GREP_MATCHES,
            Self::Files | Self::Count => model_text::GREP_FILES,
        }
    }
}

/// What to print of the matches.
#[derive(Debug, Clone, Copy)]
pub(super) struct View {
    pub(super) mode: Mode,
    /// Entries (matching lines, or files) left out from the start: earlier pages had them.
    pub(super) offset: usize,
    /// Lines shown around a match (`content` only).
    pub(super) context: usize,
}

/// The lines of one result, cut by whole lines.
struct Page {
    /// Each with whether it is an entry (a matching line, or a file).
    lines: Vec<(String, bool)>,
    /// Characters of the lines, a newline counted after each.
    chars: usize,
    max_chars: usize,
    /// A line did not fit: nothing more is taken.
    full: bool,
    /// Entries among the lines.
    shown: usize,
}

impl Page {
    fn new(max_chars: usize) -> Self {
        Self {
            lines: Vec::new(),
            chars: 0,
            max_chars,
            full: false,
            shown: 0,
        }
    }

    fn push(&mut self, line: String, entry: bool) {
        if self.full {
            return;
        }
        let chars = line.chars().count();
        let fits = self.lines.len() < MAX_GREP_LINES && self.chars + chars <= self.max_chars;
        // Up to the first entry everything is taken, so that every page moves `offset` on.
        if !fits && self.shown > 0 {
            self.full = true;
            return;
        }
        self.chars += chars + 1;
        self.shown += usize::from(entry);
        self.lines.push((line, entry));
    }

    /// Takes the last line off, unless it is the only entry; says whether it was an entry.
    fn pop(&mut self) -> Option<bool> {
        let shown = self.shown;
        let (line, entry) = self.lines.pop_if(|(_, entry)| !*entry || shown > 1)?;
        self.chars -= line.chars().count() + 1;
        self.shown -= usize::from(entry);
        Some(entry)
    }

    /// The text: the lines, `total_line` if there is one and, when entries are left after the
    /// page, the line that says where to go on. `total` counts all entries.
    fn finish(mut self, view: View, total: usize, total_line: Option<&str>) -> String {
        if self.full && view.offset + self.shown == total {
            // Only context did not fit: the last match goes to the next page, with its context.
            while self.pop() == Some(false) {}
        }
        loop {
            let next = view.offset + self.shown;
            let more =
                (next < total).then(|| model_text::grep_more(total - next, view.mode.unit(), next));
            let total_line = total_line.map(str::to_owned);
            let end: Vec<String> = total_line.into_iter().chain(more).collect();
            let end_chars: usize = end.iter().map(|l| l.chars().count() + 1).sum();
            // The newline counted after the last line is not printed.
            let fits = self.chars + end_chars <= self.max_chars.saturating_add(1);
            if fits || self.pop().is_none() {
                return self.join(end);
            }
        }
    }

    fn join(mut self, end: Vec<String>) -> String {
        // A separator left at the end of a cut page separates nothing (a file may be named so).
        while self
            .lines
            .last()
            .is_some_and(|(line, entry)| !*entry && line == "--")
        {
            self.lines.pop();
        }
        let mut lines: Vec<String> = self.lines.into_iter().map(|(line, _)| line).collect();
        lines.extend(end);
        lines.join("\n")
    }
}

/// The text of a file to search; `None` for one that is too large, unreadable or binary.
fn file_text(file: &Path) -> Option<String> {
    if !fs::metadata(file).is_ok_and(|m| m.len() <= MAX_GREP_FILE_BYTES) {
        return None;
    }
    let bytes = fs::read(file).ok()?;
    // Binary files are skipped (decode refuses them).
    decode(&bytes).ok().map(|decoded| decoded.text)
}

/// Lines `window` of the file, a matching one marked with `:`.
fn push_window(
    page: &mut Page,
    name: &str,
    lines: &[&str],
    matched: &[usize],
    window: std::ops::RangeInclusive<usize>,
) {
    for i in window {
        let entry = matched.binary_search(&i).is_ok();
        let sep = if entry { ':' } else { '-' };
        let line = cut_line(lines[i], MAX_GREP_LINE_CHARS);
        page.push(format!("{name}{sep}{}{sep}{line}", i + 1), entry);
    }
}

/// The matching lines of one file with `context` lines around them, without its first `skip`
/// matches (`skip` is less than the number of matches).
fn push_matches(
    page: &mut Page,
    name: &str,
    lines: &[&str],
    matched: &[usize],
    context: usize,
    skip: usize,
) {
    if context > 0 && !page.lines.is_empty() {
        page.push("--".to_owned(), false);
    }
    // Next line index not yet printed: past the last skipped match, so that none comes again.
    let mut printed_to = skip.checked_sub(1).map_or(0, |last| matched[last] + 1);
    let mut first = true;
    for &m in &matched[skip..] {
        let from = m.saturating_sub(context).max(printed_to);
        let to = (m + context).min(lines.len() - 1);
        if to < printed_to {
            continue;
        }
        if context > 0 && !first && from > printed_to {
            page.push("--".to_owned(), false);
        }
        first = false;
        push_window(page, name, lines, matched, from..=to);
        printed_to = to + 1;
    }
}

/// Puts what one file with matches adds to the page; `before` counts the entries of the files
/// before it. Returns how many entries it has.
fn push_file(
    page: &mut Page,
    view: View,
    name: &str,
    lines: &[&str],
    matched: &[usize],
    before: usize,
) -> usize {
    let entries = match view.mode {
        Mode::Content => matched.len(),
        Mode::Files | Mode::Count => 1,
    };
    let skip = view.offset.saturating_sub(before);
    if skip >= entries {
        return entries;
    }
    match view.mode {
        Mode::Content => push_matches(page, name, lines, matched, view.context, skip),
        Mode::Files => page.push(name.to_owned(), true),
        Mode::Count => page.push(format!("{name}:{}", matched.len()), true),
    }
    entries
}

/// The result of `grep` over `files` (each with the name it is shown by), in their order.
pub(super) fn report(
    ctx: &ToolContext,
    regex: &Regex,
    files: &[(PathBuf, String)],
    view: View,
) -> ToolOutput {
    let mut page = Page::new(ctx.limits.max_output_chars);
    // What `offset` counts, and the matching lines, of all files.
    let (mut total, mut matches) = (0usize, 0usize);
    for (file, name) in files {
        if ctx.cancel.is_cancelled() {
            return ToolOutput::error(model_text::CANCELLED);
        }
        let Some(text) = file_text(file) else {
            continue;
        };
        let lines = split_lines(&text);
        let matched: Vec<usize> = (0..lines.len())
            .filter(|&i| regex.is_match(lines[i]))
            .collect();
        if !matched.is_empty() {
            matches += matched.len();
            total += push_file(&mut page, view, name, &lines, &matched, total);
        }
    }
    if total == 0 {
        return ToolOutput::ok(model_text::NO_MATCHES);
    }
    if view.offset >= total {
        let past = model_text::grep_past_end(view.offset, total, view.mode.unit());
        return ToolOutput::error(past);
    }
    let total_line = (view.mode == Mode::Count).then(|| model_text::grep_total(matches, total));
    ToolOutput::ok(page.finish(view, total, total_line.as_deref()))
}
