//! Selecting text with the mouse: press and drag by characters, a double click for a word, a
//! triple click for a row; releasing the button copies.
//!
//! In the dialogue the ends of a selection are positions in the text ([`Anchor`]), so new rows and
//! scrolling do not move it, and what is copied is the text without the breaks of the width.
//! Elsewhere (a dialog, the input field, the status line) they are rows of the screen, and the
//! selection goes when that part of the screen changes its place.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation as _;
use unicode_width::UnicodeWidthStr as _;

use super::{Anchor, Block, Row, Transcript};
use crate::app::draw::{self, regions, screen_rows};
use crate::app::lines::CONTINUES;
use crate::app::{App, AppEffect};
use crate::host::{Copied, HostRequest};
use crate::markdown::{Join, joins};
use crate::text;

/// Presses on one cell within this time of each other are a double and a triple click.
const MULTI_CLICK: Duration = Duration::from_millis(400);
/// Rows a tick scrolls while the pointer is held at the edge of the dialogue.
const EDGE_ROWS: isize = 2;
/// Ticks a word about the copy stays: about three seconds, a failure longer.
const NOTE_TICKS: u8 = 30;
const FAILURE_TICKS: u8 = 100;

/// An end of a selection: the row and the column of its cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Point {
    /// Outside the dialogue `block` is the row of the screen.
    row: Anchor,
    column: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Dialogue,
    /// A part of the screen that is not the dialogue.
    Screen(Rect),
}

/// From one cell to another, both included, in either direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Selection {
    scope: Scope,
    from: Point,
    to: Point,
}

impl Selection {
    /// Text was put in front of the block `index`, the draft of the current answer.
    pub(super) fn draft_moved(&mut self, index: usize) {
        for point in [&mut self.from, &mut self.to] {
            if self.scope == Scope::Dialogue && point.row.block == index {
                point.row.block += 1;
            }
        }
    }

    fn ends(&self) -> (Point, Point) {
        (self.from.min(self.to), self.from.max(self.to))
    }

    /// The selected columns of `row`.
    fn columns(&self, row: Anchor) -> Option<RangeInclusive<usize>> {
        let (start, end) = self.ends();
        (start.row <= row && row <= end.row).then(|| {
            let low = if row == start.row { start.column } else { 0 };
            let high = if row == end.row {
                end.column
            } else {
                usize::MAX
            };
            low..=high
        })
    }
}

/// The left button is down.
#[derive(Debug, Clone, Copy)]
struct Drag {
    scope: Scope,
    origin: Point,
    pointer: Position,
    /// The view followed the end and was stopped on this row for the drag.
    held: Option<Anchor>,
}

#[derive(Debug, Default)]
pub(in crate::app) struct Mouse {
    /// Left to the terminal ([`App::set_mouse`]).
    pub(in crate::app) off: bool,
    drag: Option<Drag>,
    /// The last press and which click of a row of clicks it was.
    click: Option<(Instant, Position, u8)>,
    note: Option<(String, u8)>,
}

/// The graphemes of `line` that touch `columns`, each with its column: none is ever cut.
fn touched<'a>(
    line: &'a Line<'_>,
    columns: RangeInclusive<usize>,
) -> impl Iterator<Item = (usize, &'a str)> {
    let mut next = 0;
    line.spans
        .iter()
        .flat_map(|span| span.content.graphemes(true))
        .map(move |grapheme| {
            let column = next;
            next += grapheme.width();
            (column, grapheme)
        })
        .filter(move |(column, grapheme)| {
            column + grapheme.width().max(1) > *columns.start() && column <= columns.end()
        })
}

/// The columns of the run of letters, of spaces or of other signs at `column`.
fn word_at(line: &Line<'_>, column: usize) -> Option<RangeInclusive<usize>> {
    let class = |grapheme: &str| {
        let letter = |c: char| c.is_alphanumeric() || c == '_';
        (grapheme.chars().any(letter), grapheme.trim().is_empty())
    };
    let (hit, _) = touched(line, column..=column).next()?;
    let all: Vec<_> = touched(line, 0..=usize::MAX).collect();
    let at = all.iter().position(|(column, _)| *column == hit)?;
    let same = |(_, grapheme): &&(usize, &str)| class(grapheme) == class(all[at].1);
    let before = all[..at].iter().rev().take_while(same).count();
    let after = all[at..].iter().take_while(same).count();
    Some(all[at - before].0..=all[at + after - 1].0)
}

/// Rows of a selection as text: `None` starts a new line, a [`Join`] continues the row above.
fn assemble(rows: impl Iterator<Item = (String, Option<String>)>) -> String {
    let mut out = String::new();
    for (index, (text, gap)) in rows.enumerate() {
        match gap {
            Some(gap) if index > 0 => out.push_str(&gap),
            _ if index > 0 => {
                out.truncate(out.trim_end_matches(' ').len());
                out.push('\n');
            }
            _ => {}
        }
        out.push_str(&text);
    }
    out.truncate(out.trim_end().len());
    out
}

fn pick(line: &Line<'_>, columns: &RangeInclusive<usize>, indent: usize) -> String {
    touched(line, (*columns.start()).max(indent)..=*columns.end())
        .map(|(_, grapheme)| grapheme)
        .collect()
}

fn block_rows(
    rows: &[Row],
    block: usize,
    block_of: impl Fn(&Row) -> usize,
) -> impl Iterator<Item = &Row> {
    let first = rows.partition_point(|row| block_of(row) < block);
    let end = rows.partition_point(|row| block_of(row) <= block);
    rows[first..end].iter()
}

impl Transcript {
    /// The row at `y` rows from the top of a view of `height` rows; past its rows the nearest one.
    fn row_at(&self, height: usize, y: usize) -> Option<&Row> {
        let start = self.start(height);
        let shown = (self.rows.len() - start).min(height);
        let skipped = self.skipped(height);
        self.rows
            .get(start + y.saturating_sub(skipped).min(shown.checked_sub(1)?))
    }

    /// How the rows of `block` continue each other.
    fn joins(&self, block: usize, draft: Option<&str>) -> BTreeMap<usize, Join> {
        let source = match self.blocks.get(block) {
            Some(Block::Markdown(text)) => Some(text.as_str()),
            Some(Block::Plain(_) | Block::Header(_)) => None,
            None => draft,
        };
        if let Some(source) = source {
            return joins(source, self.width);
        }
        let hanging = self.hanging.contains_key(&block);
        let rows = block_rows(&self.rows, block, |row| row.anchor.block);
        rows.enumerate()
            .filter(|(_, row)| row.line.alignment == CONTINUES)
            .map(|(index, row)| {
                let indent = row.line.spans.first().filter(|_| hanging);
                let join = Join {
                    gap: String::new(),
                    indent: indent.map_or(0, |span| span.width()),
                };
                (index, join)
            })
            .collect()
    }

    /// The columns in front of the text of the row `index` of `block`, which are not copied;
    /// `None`: nothing of the row is (the drawing of the header).
    fn indent(&self, block: usize, index: usize, join: Option<&Join>) -> Option<usize> {
        match self.blocks.get(block) {
            Some(Block::Header(header)) => header.copied_from(self.width, index),
            _ => Some(join.map_or(0, |join| join.indent)),
        }
    }

    fn selected_text(&self, selection: &Selection, draft: Option<&str>) -> String {
        let mut block = None;
        let mut known = BTreeMap::new();
        let mut index = 0;
        let rows = self.rows.iter().filter_map(|row| {
            let columns = selection.columns(row.anchor)?;
            if block != Some(row.anchor.block) {
                block = Some(row.anchor.block);
                known = self.joins(row.anchor.block, draft);
                let first = |other: &Row| other.anchor.block < row.anchor.block;
                index = self.rows.partition_point(|other| other.anchor < row.anchor)
                    - self.rows.partition_point(first);
            }
            let join = known.remove(&index);
            index += 1;
            let indent = self.indent(row.anchor.block, index - 1, join.as_ref())?;
            Some((pick(&row.line, &columns, indent), join.map(|join| join.gap)))
        });
        assemble(rows)
    }
}

impl App {
    pub(in crate::app) fn mouse_event(
        &mut self,
        event: MouseEvent,
        at: Instant,
        fx: &mut Vec<AppEffect>,
    ) {
        if !self.adaptive_screen() || self.mouse.off {
            return;
        }
        let pointer = Position::new(event.column, event.row);
        match event.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.wheel(event.kind == MouseEventKind::ScrollDown);
                self.drag_to(pointer);
            }
            MouseEventKind::Down(MouseButton::Left) => self.press(pointer, at),
            MouseEventKind::Drag(MouseButton::Left) => self.drag_to(pointer),
            MouseEventKind::Up(MouseButton::Left) => {
                self.drag_to(pointer);
                self.release(fx);
            }
            _ => {}
        }
    }

    /// Ctrl+C with a selection copies it once more (`true`: the key is used up); any key ends the
    /// selection.
    pub(in crate::app) fn selection_key(&mut self, key: KeyEvent, fx: &mut Vec<AppEffect>) -> bool {
        let again = key.code == KeyCode::Char('c')
            && key.modifiers.contains(KeyModifiers::CONTROL)
            && self.transcript.selection.is_some();
        if again {
            self.copy_selection(fx);
        }
        self.clear_selection();
        again
    }

    pub(in crate::app) fn clear_selection(&mut self) {
        self.stop_drag();
        self.transcript.selection = None;
        self.mouse.note = None;
    }

    /// A tick: the pointer held at an edge of the dialogue scrolls it; the word about a copy ages.
    pub(in crate::app) fn mouse_tick(&mut self) {
        if let Some((_, ticks)) = &mut self.mouse.note {
            *ticks = ticks.saturating_sub(1);
            if *ticks == 0 {
                self.mouse.note = None;
            }
        }
        let (Some(drag), Some(selection)) = (self.mouse.drag, self.transcript.selection) else {
            return;
        };
        if drag.scope != Scope::Dialogue {
            return;
        }
        let area = regions(self).history;
        let first = self.transcript.row_at(usize::from(area.height), 0);
        // The dialogue starts at the top of the screen, so its first row is the edge there,
        // unless the selection began on it.
        let above = first.is_some_and(|row| row.anchor != selection.from.row);
        if drag.pointer.y >= area.bottom() {
            self.scroll_transcript(EDGE_ROWS);
        } else if drag.pointer.y <= area.y && above {
            self.scroll_transcript(-EDGE_ROWS);
        } else {
            return;
        }
        self.drag_to(drag.pointer);
    }

    /// Drops a selection outside the dialogue once its part of the screen is somewhere else.
    pub(in crate::app) fn check_selection(&mut self) {
        let drag = self.mouse.drag.map(|drag| drag.scope);
        let scope = self.transcript.selection.map(|s| s.scope).or(drag);
        if let Some(Scope::Screen(area)) = scope {
            let now = regions(self);
            if area != now.live {
                self.clear_selection();
            }
        }
    }

    pub(in crate::app) fn copied(&mut self, copied: Copied, fx: &mut Vec<AppEffect>) {
        self.mouse.note = Some(match copied {
            Copied::Done => (text::COPIED.to_owned(), NOTE_TICKS),
            Copied::ByTerminal(text) => {
                fx.push(AppEffect::TerminalCopy(text));
                (text::COPIED_BY_TERMINAL.to_owned(), NOTE_TICKS)
            }
            Copied::Failed(why) => (format!("{}: {why}", text::NOT_COPIED), FAILURE_TICKS),
        });
    }

    /// The word about the last copy, for the status line.
    pub(in crate::app) fn copy_note(&self) -> Option<&str> {
        self.mouse.note.as_ref().map(|(note, _)| note.as_str())
    }

    /// Shows the selection on a painted screen.
    pub(in crate::app) fn highlight(&self, buf: &mut Buffer) {
        let Some(selection) = &self.transcript.selection else {
            return;
        };
        let area = self.area(selection.scope);
        for y in area.top()..area.bottom() {
            let Some(row) = self.row_on(selection.scope, area, y) else {
                continue;
            };
            let Some(columns) = selection.columns(row) else {
                continue;
            };
            let line = draw::buffer_line(buf, y);
            for (column, grapheme) in touched(&line, columns) {
                let x = u16::try_from(column).unwrap_or(u16::MAX);
                let width = u16::try_from(grapheme.width()).unwrap_or(1);
                let cells = Rect::new(x, y, width, 1).intersection(buf.area);
                buf.set_style(cells, Style::new().add_modifier(Modifier::REVERSED));
            }
        }
    }

    fn press(&mut self, pointer: Position, at: Instant) {
        self.clear_selection();
        let count = match self.mouse.click {
            Some((last, cell, count))
                if cell == pointer && at.saturating_duration_since(last) <= MULTI_CLICK =>
            {
                count % 3 + 1
            }
            _ => 1,
        };
        self.mouse.click = Some((at, pointer, count));
        self.prepare_transcript();
        let now = regions(self);
        let scope = if now.history.contains(pointer) {
            Scope::Dialogue
        } else {
            Scope::Screen(now.live)
        };
        let Some(origin) = self.point(scope, pointer) else {
            return;
        };
        let height = usize::from(now.history.height);
        let held = self.transcript.hold(height, scope == Scope::Dialogue);
        self.mouse.drag = Some(Drag {
            scope,
            origin,
            pointer,
            held,
        });
        let columns = match count {
            2 => word_at(&self.line(scope, origin), origin.column),
            3 => Some(0..=usize::MAX),
            _ => None,
        };
        self.transcript.selection = columns.map(|columns| Selection {
            scope,
            from: Point {
                column: *columns.start(),
                ..origin
            },
            to: Point {
                column: *columns.end(),
                ..origin
            },
        });
    }

    /// The pointer moved with the button down, or the text under it did.
    fn drag_to(&mut self, pointer: Position) {
        let Some(drag) = &mut self.mouse.drag else {
            return;
        };
        let moved = drag.pointer != pointer;
        drag.pointer = pointer;
        let drag = *drag;
        let Some(to) = self.point(drag.scope, pointer) else {
            return;
        };
        if let Some(selection) = &mut self.transcript.selection {
            // Without a move the word or the row of a click stays whole.
            if moved || to.row != selection.to.row {
                selection.to = to;
            }
        } else if to != drag.origin {
            self.transcript.selection = Some(Selection {
                scope: drag.scope,
                from: drag.origin,
                to,
            });
        }
    }

    fn release(&mut self, fx: &mut Vec<AppEffect>) {
        self.stop_drag();
        self.copy_selection(fx);
    }

    /// The view goes back to the end if only the drag held it.
    fn stop_drag(&mut self) {
        if let Some(drag) = self.mouse.drag.take()
            && drag.held.is_some()
            && drag.held == self.transcript.top
        {
            self.transcript.set_top(None);
        }
    }

    fn copy_selection(&mut self, fx: &mut Vec<AppEffect>) {
        let Some(selection) = &self.transcript.selection else {
            return;
        };
        let text = match selection.scope {
            Scope::Dialogue => {
                let draft = self.stream.as_ref().map(|stream| stream.text());
                self.transcript.selected_text(selection, draft)
            }
            Scope::Screen(_) => {
                let rows = screen_rows(self);
                let rows = (0..).zip(&rows).filter_map(|(y, row)| {
                    let columns = selection.columns(screen_point(y))?;
                    let gap = row.continues.then(String::new);
                    Some((pick(&row.line, &columns, row.indent), gap))
                });
                assemble(rows)
            }
        };
        if text.is_empty() {
            self.transcript.selection = None;
        } else {
            fx.push(AppEffect::Host(HostRequest::Copy(text)));
        }
    }

    fn area(&self, scope: Scope) -> Rect {
        match scope {
            Scope::Dialogue => regions(self).history,
            Scope::Screen(area) => area,
        }
    }

    /// The row of `scope` drawn on the row `y` of the screen.
    fn row_on(&self, scope: Scope, area: Rect, y: u16) -> Option<Anchor> {
        let height = usize::from(area.height);
        let from_top = usize::from(y - area.y);
        match scope {
            Scope::Screen(_) => Some(screen_point(y)),
            // A short dialogue leaves the rows at the top empty.
            Scope::Dialogue if from_top < self.transcript.skipped(height) => None,
            Scope::Dialogue => Some(self.transcript.row_at(height, from_top)?.anchor),
        }
    }

    /// The row of the screen under the last row of the dialogue shown in `area`.
    fn text_end(&self, area: Rect) -> u16 {
        let height = usize::from(area.height);
        let used = self.transcript.skipped(height) + self.transcript.rows.len();
        area.y + u16::try_from(used.min(height)).unwrap_or(area.height)
    }

    /// The place of `scope` under `pointer`, or the nearest one.
    fn point(&self, scope: Scope, pointer: Position) -> Option<Point> {
        let area = self.area(scope);
        let end = match scope {
            Scope::Dialogue => self.text_end(area),
            Scope::Screen(_) => area.bottom(),
        };
        let column = match pointer.y {
            y if y < area.top() => 0,
            y if y >= end => usize::MAX,
            _ => usize::from(pointer.x),
        };
        let y = pointer
            .y
            .clamp(area.top(), area.bottom().saturating_sub(1).max(area.top()));
        match (self.row_on(scope, area, y), scope) {
            (Some(row), _) => Some(Point { row, column }),
            (None, Scope::Dialogue) => {
                let first = self.transcript.rows.first()?.anchor;
                Some(Point {
                    row: first,
                    column: 0,
                })
            }
            (None, Scope::Screen(_)) => None,
        }
    }

    fn line(&self, scope: Scope, point: Point) -> Line<'static> {
        let line = match scope {
            Scope::Dialogue => {
                let mut rows = self.transcript.rows.iter();
                rows.find(|row| row.anchor == point.row)
                    .map(|row| row.line.clone())
            }
            Scope::Screen(_) => screen_rows(self)
                .into_iter()
                .nth(point.row.block)
                .map(|row| row.line),
        };
        line.unwrap_or_default()
    }
}

fn screen_point(y: u16) -> Anchor {
    Anchor {
        block: usize::from(y),
        offset: 0,
    }
}

#[test]
fn doubling_plain_blocks_does_not_quadruple_row_visits() {
    fn visits(count: usize) -> usize {
        let rows: Vec<_> = (0..count)
            .map(|block| Row {
                anchor: Anchor { block, offset: 0 },
                line: Line::from("x"),
            })
            .collect();
        let seen = std::cell::Cell::new(0);
        for block in 0..count {
            let mut found = block_rows(&rows, block, |row| {
                seen.set(seen.get() + 1);
                row.anchor.block
            });
            assert_eq!(found.next().map(|row| row.anchor.block), Some(block));
            assert!(found.next().is_none());
        }
        seen.get()
    }
    assert!(visits(2_000) < 3 * visits(1_000));
}

#[cfg(test)]
mod tests;
