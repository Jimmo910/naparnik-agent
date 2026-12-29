//! `/theme` and the look the user's settings give. The list shows the theme under the highlight
//! at once, on the whole screen and on a small sample; Enter keeps it and asks the host to save
//! it, Esc returns the theme there was. Like the `/resume` list it has the keyboard while it is
//! open.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::{StatusParts, ThemeName};
use ratatui::buffer::Buffer;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::lines::truncate;
use super::resume::{Move, move_selection, pick_rows};
use super::{App, AppEffect};
use crate::host::HostRequest;
use crate::marks;
use crate::text;
use crate::theme::Theme;

/// The open `/theme` list.
#[derive(Debug, Clone, Copy)]
pub(super) struct ThemeList {
    selected: usize,
    retry: bool,
    /// The theme Esc returns.
    before: ThemeName,
}

impl ThemeList {
    pub(super) fn lines(self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        let rows: Vec<String> = ThemeName::ALL
            .into_iter()
            .map(|name| {
                let now = if name == self.before {
                    text::THEME_CURRENT
                } else {
                    ""
                };
                format!("{} - {}{now}", name.name(), text::theme_about(name))
            })
            .collect();
        let mut out = vec![Line::from(Span::styled(text::THEME_TITLE, theme.bold()))];
        out.extend(pick_rows(&rows, self.selected, theme));
        out.push(Line::from(if self.retry {
            Span::styled(text::LIST_RETRY, theme.warning())
        } else {
            Span::styled(text::THEME_KEYS, theme.dim())
        }));
        if theme.no_color {
            out.push(Line::from(text::THEME_NO_COLOR));
        }
        out.extend(sample(theme));
        out.into_iter().map(|line| truncate(line, width)).collect()
    }
}

/// The main elements of the screen: text, a diff of two lines, an error, a hint.
fn sample(theme: Theme) -> [Line<'static>; 5] {
    let styles: [Style; 5] = [
        Style::new(),
        theme.added(),
        theme.removed(),
        theme.error(),
        theme.dim(),
    ];
    let mut texts = text::THEME_SAMPLE.into_iter();
    styles.map(|style| Line::from(Span::styled(texts.next().unwrap_or_default(), style)))
}

impl App {
    /// The theme of the screen (`[tui] theme`, then `/theme`).
    pub fn set_theme(&mut self, name: ThemeName) {
        self.theme.name = name;
    }

    pub fn theme_name(&self) -> ThemeName {
        self.theme.name
    }

    /// Whether the terminal's font lacks some of the marks: others are drawn then (`crate::marks`).
    pub(crate) fn set_old_font(&mut self, old_font: bool) {
        self.old_font = old_font;
    }

    pub(crate) fn old_font(&self) -> bool {
        self.old_font
    }

    /// The drawn screen in the colors of the theme and with the marks the font has.
    pub(super) fn finish_screen(&self, buf: &mut Buffer) {
        self.theme.repaint(buf);
        if self.old_font {
            marks::redraw(buf);
        }
    }

    /// The parts of the status line (`[tui] status`).
    pub fn set_status_parts(&mut self, parts: StatusParts) {
        self.status_parts = parts;
    }

    pub(super) fn theme_command(&mut self, arg: &str, fx: &mut Vec<AppEffect>) {
        if arg.is_empty() {
            let now = self.theme.name;
            let selected = ThemeName::ALL.into_iter().position(|name| name == now);
            self.themes = Some(ThemeList {
                selected: selected.unwrap_or_default(),
                retry: false,
                before: now,
            });
            return;
        }
        match ThemeName::parse(arg) {
            Some(name) => self.keep_theme(name, fx),
            None => {
                let line = text::unknown_theme(arg, &ThemeName::names());
                self.note(&line, self.theme.warning(), fx);
            }
        }
    }

    fn keep_theme(&mut self, name: ThemeName, fx: &mut Vec<AppEffect>) {
        self.theme.name = name;
        fx.push(AppEffect::Host(HostRequest::SaveTheme(name)));
    }

    /// Closes the list without a choice: the theme there was comes back.
    pub(super) fn close_themes(&mut self) {
        if let Some(list) = self.themes.take() {
            self.theme.name = list.before;
        }
    }

    /// A window of the host's answer (`/diff`, `/resume`, `/rewind`) has the keys before the
    /// lists of `/theme` and `/config`: they close.
    pub(super) fn yield_themes(&mut self) {
        if self.resume.is_some() || self.rewind.is_open() || self.diff.is_some() {
            self.close_themes();
            self.config = None;
        }
    }

    #[cfg(test)]
    pub(super) fn themes_open_for_test(&mut self) {
        self.theme_command("", &mut Vec::new());
    }

    pub(super) fn theme_key(&mut self, key: KeyEvent, burst: bool, fx: &mut Vec<AppEffect>) {
        let Some(list) = &mut self.themes else {
            return;
        };
        list.retry = burst && key.code == KeyCode::Enter;
        if list.retry {
            return;
        }
        let ctrl_c =
            key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
        let step = if ctrl_c {
            Move::Close
        } else {
            move_selection(key, &mut list.selected, ThemeName::ALL.len())
        };
        let selected = ThemeName::ALL
            .get(list.selected)
            .copied()
            .unwrap_or_default();
        match step {
            Move::Stay => self.theme.name = selected,
            Move::Close => self.close_themes(),
            Move::Choose => {
                self.themes = None;
                self.keep_theme(selected, fx);
            }
        }
    }
}

#[cfg(test)]
mod tests;
