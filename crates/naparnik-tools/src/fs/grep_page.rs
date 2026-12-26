//! What `grep` prints from the files that have matches: the matching lines, the file names or the
//! counts, from `offset` on. A long result is cut at its end by whole lines and then names the
//! `offset` to go on from. It has to fit `max_output_chars` with that line, or the engine would
//! cut the middle out of it.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use naparnik_core::tool::{ToolContext, ToolOutput};
use regex::Regex;

mod cursor;

use self::cursor::{Start, Walk};
use super::encoding::{BINARY_PROBE, decode};
use super::search::GrepArgs;
use super::{MAX_GREP_LINES, chars, cut_line, first_chars, split_lines};
use crate::model_text;

/// Files larger than this are not searched.
const MAX_GREP_FILE_BYTES: u64 = 20 * 1024 * 1024;
/// Longest line shown whole, in characters.
const MAX_GREP_LINE_CHARS: usize = 500;

/// The `output_mode` of a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    fn finish(
        mut self,
        args: &GrepArgs,
        walk: &Walk,
        total: usize,
        total_line: Option<&str>,
        skipped: &str,
    ) -> String {
        let view = args.view;
        let notice = if skipped.is_empty() {
            0
        } else {
            chars(skipped) + 1
        };
        if self.full && view.offset + self.shown == total {
            // Only context did not fit: the last match goes to the next page, with its context.
            while self.pop() == Some(false) {}
        }
        loop {
            let next = view.offset + self.shown;
            let more = (next < total).then(|| {
                let count = args.cursor.is_none().then_some(total - next);
                let cursor = walk.offer(next, self.max_chars);
                model_text::grep_more(count, view.mode.unit(), next, cursor.as_deref())
            });
            let total_line = total_line.map(str::to_owned);
            let mut end: Vec<String> = total_line.into_iter().chain(more).collect();
            let end_chars: usize = end.iter().map(|l| l.chars().count() + 1).sum();
            // The newline counted after the last line is not printed.
            let budget = self.max_chars.saturating_add(1);
            let used = self.chars + end_chars;
            let fits = used + notice <= budget;
            if fits || self.pop().is_none() {
                // Keep the only entry and the next offset even with a very small budget.
                let room = budget.saturating_sub(used + 1);
                if room > 0 && !skipped.is_empty() {
                    end.insert(0, first_chars(skipped, room).to_owned());
                }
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

enum Skip {
    TooLarge,
    Unreadable(std::io::Error),
    Binary,
}

impl Skip {
    fn error(&self, name: &str) -> ToolOutput {
        ToolOutput::error(match self {
            Self::TooLarge => model_text::grep_too_large(name),
            Self::Unreadable(e) => model_text::io_failed(name, e),
            Self::Binary => model_text::binary(name),
        })
    }
}

/// Directory searches ignore binary files and report the other omissions with a few examples.
#[derive(Default)]
struct Skipped {
    large: usize,
    unreadable: usize,
    names: Vec<String>,
}

impl Skipped {
    fn add(&mut self, name: &str, reason: &Skip) {
        match reason {
            Skip::TooLarge => self.large += 1,
            Skip::Unreadable(_) => self.unreadable += 1,
            Skip::Binary => return,
        }
        if self.names.len() < 3 {
            self.names.push(cut_line(name, 100));
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static FILE_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn file_text(file: &Path) -> Result<String, Skip> {
    #[cfg(test)]
    FILE_READS.set(FILE_READS.get() + 1);
    let file = fs::File::open(file).map_err(Skip::Unreadable)?;
    let large = file.metadata().map_err(Skip::Unreadable)?.len() > MAX_GREP_FILE_BYTES;
    let limit = if large {
        BINARY_PROBE as u64
    } else {
        MAX_GREP_FILE_BYTES + 1
    };
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(Skip::Unreadable)?;
    if large || bytes.len() as u64 > MAX_GREP_FILE_BYTES {
        // The file may have grown since metadata(). Only probe its beginning in either case.
        decode(&bytes[..bytes.len().min(BINARY_PROBE)]).map_err(|_| Skip::Binary)?;
        return Err(Skip::TooLarge);
    }
    decode(&bytes)
        .map(|decoded| decoded.text)
        .map_err(|_| Skip::Binary)
}

/// Only the first hit matters when listing file names. Counts and content need every hit.
fn matching_lines<'a>(
    mode: Mode,
    regex: &Regex,
    lines: impl Iterator<Item = &'a str>,
) -> Vec<usize> {
    let limit = if mode == Mode::Files { 1 } else { usize::MAX };
    lines
        .enumerate()
        .filter(|(_, line)| regex.is_match(line))
        .map(|(i, _)| i)
        .take(limit)
        .collect()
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
        if page.full {
            break;
        }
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
    if skip >= entries || page.full {
        return entries;
    }
    match view.mode {
        Mode::Content => push_matches(page, name, lines, matched, view.context, skip),
        Mode::Files => page.push(name.to_owned(), true),
        Mode::Count => page.push(format!("{name}:{}", matched.len()), true),
    }
    entries
}

struct Results {
    page: Page,
    walk: Walk,
    total: usize,
    matches: usize,
    skipped: Skipped,
}

impl Results {
    fn has_next(&self, view: View) -> bool {
        self.page.full && self.total > view.offset + self.page.shown
    }

    /// After the page and its lookahead, only the exact totals matter.
    fn count_rest(&mut self, mode: Mode, regex: &Regex, text: &str) {
        let mut lines = text.split_terminator('\n');
        if mode == Mode::Files {
            self.total += usize::from(lines.any(|line| regex.is_match(line)));
            return;
        }
        let count = lines.filter(|line| regex.is_match(line)).count();
        self.matches += count;
        self.total += if mode == Mode::Count {
            usize::from(count > 0)
        } else {
            count
        };
    }

    fn add(
        &mut self,
        view: View,
        regex: &Regex,
        index: usize,
        name: &str,
        text: &str,
    ) -> Result<(), ToolOutput> {
        if self.has_next(view) {
            self.count_rest(view.mode, regex, text);
            return Ok(());
        }
        let (lines, matched) = matches_in_file(view.mode, regex, text);
        if matched.is_empty() {
            return Ok(());
        }
        self.matches += matched.len();
        let before = self.total;
        let entries = push_file(&mut self.page, view, name, &lines, &matched, before);
        self.total = before
            .checked_add(entries)
            .ok_or_else(|| ToolOutput::error(model_text::GREP_RESTART))?;
        if self.total > view.offset {
            self.walk.record(index, before, view.mode, text);
        }
        Ok(())
    }

    fn answer(self, args: &GrepArgs) -> ToolOutput {
        let view = args.view;
        let skipped = self.skipped;
        let note = model_text::grep_skipped(skipped.large, skipped.unreadable, &skipped.names);
        let finish = |line| self.page.finish(args, &self.walk, self.total, line, &note);
        if self.total > 0 && view.offset >= self.total {
            let past = model_text::grep_past_end(view.offset, self.total, view.mode.unit());
            return ToolOutput::error(finish(Some(&past)));
        }
        let total_line = if args.cursor.is_some() {
            Some(model_text::GREP_CONTINUED.to_owned())
        } else if self.total == 0 {
            Some(model_text::NO_MATCHES.to_owned())
        } else {
            (view.mode == Mode::Count).then(|| model_text::grep_total(self.matches, self.total))
        };
        ToolOutput::ok(finish(total_line.as_deref()))
    }
}

/// The initial search computes exact totals and omissions. A continuation reads only
/// through the next page and its first unprinted match. It makes no claims about other pages.
pub(super) fn report(
    ctx: &ToolContext,
    regex: &Regex,
    files: impl IntoIterator<Item = (PathBuf, String)>,
    args: &GrepArgs,
    named: bool,
) -> ToolOutput {
    let Some(start) = Start::parse(args) else {
        return ToolOutput::error(model_text::GREP_RESTART);
    };
    let mut results = Results {
        page: Page::new(ctx.limits.max_output_chars),
        walk: Walk::new(args),
        total: start.before,
        matches: 0,
        skipped: Skipped::default(),
    };
    let mut verified = args.cursor.is_none();
    for (index, (file, name)) in files.into_iter().enumerate() {
        if ctx.cancel.is_cancelled() {
            return ToolOutput::error(model_text::CANCELLED);
        }
        let past_page = results.has_next(args.view);
        results.walk.visit(index, &file, past_page);
        if index < start.file {
            continue;
        }
        let text = match file_text(&file) {
            Ok(text) => text,
            Err(reason) if named => return reason.error(&name),
            Err(_) if !verified => return ToolOutput::error(model_text::GREP_RESTART),
            Err(reason) => {
                results.skipped.add(&name, &reason);
                continue;
            }
        };
        if let Err(error) = results.add(args.view, regex, index, &name, &text) {
            return error;
        }
        if !verified {
            if results.walk.token(args.view.offset) != args.cursor {
                return ToolOutput::error(model_text::GREP_RESTART);
            }
            verified = true;
        }
        if args.cursor.is_some() && results.has_next(args.view) {
            break;
        }
    }
    if ctx.cancel.is_cancelled() {
        return ToolOutput::error(model_text::CANCELLED);
    }
    if !verified {
        return ToolOutput::error(model_text::GREP_RESTART);
    }
    results.answer(args)
}

/// Only content pages need random access to the lines around a match.
fn matches_in_file<'a>(mode: Mode, regex: &Regex, text: &'a str) -> (Vec<&'a str>, Vec<usize>) {
    if mode != Mode::Content {
        let matched = matching_lines(mode, regex, text.split_terminator('\n'));
        return (Vec::new(), matched);
    }
    let lines = split_lines(text);
    let matched = matching_lines(mode, regex, lines.iter().copied());
    (lines, matched)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_lost_after_the_walk_is_reported_as_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_owned();
        let ctx = ToolContext::new(root.clone(), root);
        let files = [(dir.path().join("gone"), "gone".to_owned())];
        let regex = Regex::new("hit").unwrap();
        let args = super::super::search::grep_args(&serde_json::json!({"pattern":"hit"})).unwrap();
        let result = report(&ctx, &regex, files, &args, false);
        assert!(
            result.text.contains("1 unreadable (gone)"),
            "{}",
            result.text
        );
    }

    #[test]
    fn only_files_mode_stops_after_the_first_matching_line() {
        let regex = Regex::new("hit").unwrap();
        for mode in [Mode::Files, Mode::Content, Mode::Count] {
            let mut visited = 0;
            let lines = ["miss", "hit", "hit", "miss"]
                .into_iter()
                .inspect(|_| visited += 1);
            let found = matching_lines(mode, &regex, lines);
            if mode == Mode::Files {
                assert_eq!(visited, 2);
                assert_eq!(found, [1]);
            } else {
                assert_eq!(visited, 4);
                assert_eq!(found, [1, 2]);
            }
        }
    }
}
