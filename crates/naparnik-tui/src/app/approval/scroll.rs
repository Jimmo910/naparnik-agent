//! The window of a question that does not fit: the lines in sight, the scrolling and how far the
//! question has been seen. A command that runs without the sandbox shows every one of its lines
//! before it can be answered ([`Scroll::complete`]); any other question keeps its first and last
//! lines around a cut ([`middle_cut`]).

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::text::{Line, Span};

use crate::app::WHEEL_ROWS;
use crate::text;
use crate::theme::Theme;

/// The window of the question's lines and how far it has been seen (set while drawing).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Scroll {
    /// The first line of the window.
    pub(super) first: Cell<usize>,
    /// The window of the last [`super::ApprovalPrompt::lines`]: first line, end (exclusive), total.
    pub(super) window: Cell<(usize, usize, usize)>,
    /// Every line before this one has been drawn (the window grows it only from where it was).
    pub(super) seen: Cell<usize>,
    /// The width the question was last laid out at.
    pub(super) width: Cell<u16>,
}

impl Scroll {
    /// PgDn and PgUp move by the height of the question window less one line.
    pub(in crate::app) fn key(&self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::PageDown => self.step(true, usize::MAX),
            KeyCode::PageUp => self.step(false, usize::MAX),
            _ => return false,
        }
        true
    }

    /// A notch of the wheel; `false`: the whole question is in sight, nothing to scroll.
    pub(in crate::app) fn wheel(&self, down: bool) -> bool {
        let (first, end, total) = self.window.get();
        if end - first >= total {
            return false;
        }
        self.step(down, WHEEL_ROWS);
        true
    }

    /// Moves by `rows`, at most by the window less one line: no line is ever skipped.
    fn step(&self, down: bool, rows: usize) {
        let (first, end, total) = self.window.get();
        let step = end.saturating_sub(first).saturating_sub(1).max(1).min(rows);
        self.first.set(match down {
            true if end < total => first + step,
            true => first,
            false => first.saturating_sub(step),
        });
    }

    /// Unsandboxed runs require scrolling through the question.
    /// Other questions show the first and last lines around a cut ([`middle_cut`]).
    pub(super) fn within(
        &self,
        require_all: bool,
        question: Vec<Line<'static>>,
        room: usize,
        theme: Theme,
    ) -> Vec<Line<'static>> {
        if require_all {
            return self.scrolled(&question, room, theme, text::approval_scroll);
        }
        self.window.set((0, question.len(), question.len()));
        middle_cut(question, room, theme)
    }

    /// `lines` in at most `room` rows: a window of them and `marker` (its first and last line, the
    /// total) when they do not fit.
    pub(in crate::app) fn scrolled(
        &self,
        lines: &[Line<'static>],
        room: usize,
        theme: Theme,
        marker: fn(usize, usize, usize) -> String,
    ) -> Vec<Line<'static>> {
        let total = lines.len();
        let range = self.page(total, room);
        let mut out = lines[range.clone()].to_vec();
        if total <= room {
            return out;
        }
        out.push(Line::from(Span::styled(
            marker(range.start + 1, range.end, total),
            theme.dim(),
        )));
        out
    }

    /// Keep one row for the position marker when there are several pages.
    pub(super) fn page(&self, total: usize, room: usize) -> std::ops::Range<usize> {
        if total <= room {
            self.window.set((0, total, total));
            return 0..total;
        }
        let height = room.saturating_sub(1).max(1);
        let first = self.first.get().min(total - height);
        self.first.set(first);
        self.window.set((first, first + height, total));
        first..first + height
    }

    /// Every line of the question has been drawn.
    pub(super) fn complete(&self) -> bool {
        let (_, _, total) = self.window.get();
        self.seen.get() >= total
    }

    /// The window in sight reaches the last line of the question.
    pub(super) fn last_line_in_sight(&self) -> bool {
        let (_, end, total) = self.window.get();
        end >= total
    }

    /// The window just drawn counts as seen when it starts within what was seen already.
    pub(super) fn drawn(&self) {
        let (first, end, _) = self.window.get();
        if first <= self.seen.get() {
            self.seen.set(self.seen.get().max(end));
        }
    }

    /// The question is laid out at another width: its lines are not the ones that were read, so
    /// the reading starts again from the first line.
    pub(super) fn rewrap(&self, width: u16) {
        if self.width.get() != width {
            self.width.set(width);
            self.first.set(0);
            self.seen.set(0);
        }
    }
}

/// `lines` in at most `room` lines (but never fewer than two): the first ones, "… ещё N строк",
/// the last ones.
fn middle_cut(lines: Vec<Line<'static>>, room: usize, theme: Theme) -> Vec<Line<'static>> {
    if lines.len() <= room {
        return lines;
    }
    let keep = room.max(2) - 1;
    let first = keep.div_ceil(2);
    let last = keep - first;
    let hidden = lines.len() - first - last;
    let mut out = Vec::with_capacity(keep + 1);
    let mut rest = lines.into_iter();
    out.extend(rest.by_ref().take(first));
    out.push(Line::from(Span::styled(
        text::more_lines(hidden),
        theme.dim(),
    )));
    out.extend(rest.skip(hidden));
    out
}
