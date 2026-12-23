//! The `/diff` view: the changes by file over the whole screen. ↑↓ (or `k`/`j`, also with the
//! Russian layout on: `л`/`о`) move between the files, PageUp/PageDown, Space and Shift+↑↓ scroll
//! one, Esc (or `q`, `й`) closes. Like the `/resume` list it has the keyboard while it is open.

#[cfg(test)]
mod tests;

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::display::sanitize;
use naparnik_core::slash::{DIFF_USAGE, DiffShow};
use ratatui::text::{Line, Span};

use super::lines::{truncate, wrap};
use super::scroll::WHEEL_ROWS;
use super::tools::diff_style;
use super::{App, AppEffect};
use crate::host::HostRequest;
use crate::text;
use crate::theme::Theme;

/// Lines of the diff the view takes, over all files.
const MAX_LINES: usize = 20_000;
/// A longer line is cut.
const MAX_LINE_CHARS: usize = 2_000;
const TAB: &str = "    ";

/// One entry of the view: a file of the patch, or the list of the untracked ones.
#[derive(Debug)]
struct Section {
    name: String,
    lines: Vec<String>,
}

#[derive(Debug)]
pub(super) struct DiffView {
    sections: Vec<Section>,
    selected: usize,
    /// The first line of the file on screen.
    top: usize,
    /// Lines of the file the last frame showed: a page.
    shown: Cell<usize>,
}

impl DiffView {
    /// `None`: nothing has changed.
    pub(super) fn new(patch: &str, untracked: &[String]) -> Option<Self> {
        let mut sections = sections(patch);
        if !untracked.is_empty() {
            sections.push(Section {
                name: text::DIFF_UNTRACKED.to_owned(),
                lines: untracked.iter().take(MAX_LINES).map(|n| clean(n)).collect(),
            });
        }
        (!sections.is_empty()).then(|| Self {
            sections,
            selected: 0,
            top: 0,
            shown: Cell::new(1),
        })
    }

    fn length(&self) -> usize {
        self.sections
            .get(self.selected)
            .map_or(0, |s| s.lines.len())
    }

    fn select(&mut self, file: usize) {
        let file = file.min(self.sections.len().saturating_sub(1));
        if file != self.selected {
            self.selected = file;
            self.top = 0;
        }
    }

    fn scroll(&mut self, lines: usize, down: bool) {
        self.top = if down {
            (self.top + lines).min(self.length().saturating_sub(1))
        } else {
            self.top.saturating_sub(lines)
        };
    }

    /// A page forward, unless the end of the file is on screen already.
    fn page_down(&mut self) {
        let next = self.top + self.shown.get();
        if next < self.length() {
            self.top = next;
        }
    }

    pub(super) fn wheel(&mut self, down: bool) {
        self.scroll(WHEEL_ROWS, down);
    }

    /// `true`: the view is to be closed.
    pub(super) fn key(&mut self, key: KeyEvent) -> bool {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match crate::input::answer_key(key).code {
            KeyCode::Esc | KeyCode::Char('q') => return true,
            KeyCode::Up if shift => self.scroll(1, false),
            KeyCode::Down if shift => self.scroll(1, true),
            KeyCode::Up | KeyCode::Char('k') => self.select(self.selected.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.select(self.selected + 1),
            KeyCode::PageUp => self.scroll(self.shown.get(), false),
            KeyCode::PageDown | KeyCode::Char(' ') => self.page_down(),
            KeyCode::Home => self.top = 0,
            KeyCode::End => self.top = self.length().saturating_sub(self.shown.get()),
            _ => {}
        }
        false
    }

    /// Exactly `rows` lines (at least three): the file's name, its diff from the top, the keys.
    pub(super) fn lines(&self, width: u16, theme: Theme, rows: usize) -> Vec<Line<'static>> {
        let body = rows.saturating_sub(2).max(1);
        let Some(section) = self.sections.get(self.selected) else {
            return Vec::new();
        };
        let title = format!(
            "{} {} {} {}: {}",
            text::DIFF_TITLE,
            self.selected + 1,
            text::DIFF_OF,
            self.sections.len(),
            section.name
        );
        let mut out = vec![truncate(
            Line::from(Span::styled(title, theme.bold())),
            width,
        )];
        let mut shown = 0;
        for line in section.lines.iter().skip(self.top) {
            let styled = Line::from(Span::styled(line.clone(), diff_style(line, theme)));
            let wrapped = wrap(styled, width);
            // A line that does not fit waits for the next page, unless it is the only one.
            if shown > 0 && out.len() + wrapped.len() > body + 1 {
                break;
            }
            out.extend(wrapped);
            shown += 1;
            if out.len() > body {
                break;
            }
        }
        out.truncate(body + 1);
        out.resize(body + 1, Line::default());
        self.shown.set(shown.max(1));
        let place = format!(
            "{}-{} {} {} · {}",
            self.top + 1,
            self.top + shown,
            text::DIFF_OF,
            section.lines.len(),
            text::DIFF_KEYS
        );
        out.push(truncate(
            Line::from(Span::styled(place, theme.dim())),
            width,
        ));
        out
    }
}

/// A line of the diff fit for the screen.
fn clean(line: &str) -> String {
    let cut: String = line.chars().take(MAX_LINE_CHARS).collect();
    sanitize(&cut.replace('\t', TAB)).into_owned()
}

/// The patch by file: each starts at its `diff --git` line (`diff --cc` during a merge).
fn sections(patch: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    for line in patch.lines().take(MAX_LINES) {
        if let Some(name) = file_of(line) {
            out.push(Section {
                name: clean(name),
                lines: Vec::new(),
            });
        }
        if let Some(section) = out.last_mut() {
            section.lines.push(clean(line));
        }
    }
    if patch.lines().nth(MAX_LINES).is_some()
        && let Some(section) = out.last_mut()
    {
        section.lines.push(text::DIFF_CUT.to_owned());
    }
    out
}

/// The file a header line of the patch starts.
fn file_of(line: &str) -> Option<&str> {
    if let Some(names) = line.strip_prefix("diff --git ") {
        return Some(names.rsplit_once(" b/").map_or(names, |(_, new)| new));
    }
    line.strip_prefix("diff --cc ")
        .or_else(|| line.strip_prefix("diff --combined "))
}

impl App {
    pub(super) fn diff_command(&mut self, show: Option<DiffShow>, fx: &mut Vec<AppEffect>) {
        match show {
            Some(DiffShow::Files) => fx.push(AppEffect::Host(HostRequest::DiffFiles)),
            Some(DiffShow::Stat) => fx.push(AppEffect::Host(HostRequest::Diff)),
            None => self.note(DIFF_USAGE, self.theme.warning(), fx),
        }
    }

    pub(super) fn open_diff(&mut self, patch: &str, untracked: &[String], fx: &mut Vec<AppEffect>) {
        // Asked for before a turn began: the view would hide what the turn asks.
        if self.turn.is_some() {
            self.note(text::BUSY, self.theme.dim(), fx);
            return;
        }
        self.diff = DiffView::new(patch, untracked);
        if self.diff.is_none() {
            self.note(text::DIFF_CLEAN, self.theme.dim(), fx);
        }
    }

    pub(super) fn diff_key(&mut self, key: KeyEvent) {
        let ctrl_c =
            key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        if self
            .diff
            .as_mut()
            .is_some_and(|view| ctrl_c || view.key(key))
        {
            self.diff = None;
        }
    }
}
