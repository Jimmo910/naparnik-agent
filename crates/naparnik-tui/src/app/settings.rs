//! The `/config` list: the settings the host read, the highlighted one changed by Enter. The app
//! writes nothing: it asks the host. Like the `/theme` list it has the keyboard while open.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::config::{StatusPart, ThemeName};
use ratatui::text::{Line, Span};

use super::lines::truncate;
use super::resume::{Move, move_selection, pick_rows};
use super::{App, AppEffect};
use crate::host::{ConfigAnswer, HostRequest};
use crate::text;
use crate::theme::Theme;

/// The open `/config` list.
#[derive(Debug, Clone)]
pub(super) struct ConfigList {
    answer: ConfigAnswer,
    selected: usize,
    retry: bool,
}

impl ConfigList {
    pub(super) fn lines(&self, width: u16, theme: Theme) -> Vec<Line<'static>> {
        let rows: Vec<String> = self.answer.rows.iter().map(|r| r.line.clone()).collect();
        let mut out = vec![Line::from(Span::styled(text::CONFIG_TITLE, theme.bold()))];
        out.extend(pick_rows(&rows, self.selected, theme));
        match &self.answer.said {
            Some(Ok(said)) => out.push(Line::from(Span::styled(said.clone(), theme.ok()))),
            Some(Err(said)) => out.push(Line::from(Span::styled(said.clone(), theme.error()))),
            None => {}
        }
        out.push(Line::from(if self.retry {
            Span::styled(text::LIST_RETRY, theme.warning())
        } else {
            Span::styled(text::CONFIG_KEYS, theme.dim())
        }));
        out.into_iter().map(|line| truncate(line, width)).collect()
    }

    /// What Enter on the highlighted row sets; `None`: a setting of the file alone.
    fn chosen(&self) -> Option<(String, String)> {
        let row = self.answer.rows.get(self.selected)?;
        Some((row.name.clone(), row.next.clone()?))
    }
}

impl App {
    pub(super) fn config_command(&mut self, arg: &str, fx: &mut Vec<AppEffect>) {
        let set = arg
            .split_once(char::is_whitespace)
            .map(|(name, value)| (name.to_owned(), value.trim().to_owned()));
        // A name alone shows the list, as no words do.
        let list = set.is_none();
        fx.push(AppEffect::Host(HostRequest::Config { set, list }));
    }

    /// The host's answer: the look changes at once; the rows open or refresh the list. Without
    /// rows, or when a turn has started meanwhile, the line goes to the history; a list does not
    /// open over a turn, an open one is still refreshed.
    pub(super) fn config_answer(&mut self, mut answer: ConfigAnswer, fx: &mut Vec<AppEffect>) {
        if let Some((name, value)) = &answer.set {
            self.apply_setting(name, value);
        }
        let busy = self.turn.is_some();
        if answer.rows.is_empty() || busy {
            self.config_said(answer.said.take(), fx);
        }
        if !answer.rows.is_empty() && (!busy || self.config.is_some()) {
            self.close_themes();
            let selected = self.config.as_ref().map_or(0, |list| list.selected);
            self.config = Some(ConfigList {
                answer,
                selected,
                retry: false,
            });
        }
    }

    fn config_said(&self, said: Option<Result<String, String>>, fx: &mut Vec<AppEffect>) {
        match said {
            Some(Ok(said)) => self.note_text(&said, fx),
            Some(Err(said)) => self.note(&said, self.theme.warning(), fx),
            None => {}
        }
    }

    /// The settings of the screen; the others take effect after a restart.
    fn apply_setting(&mut self, name: &str, value: &str) {
        if name == "tui.theme" {
            if let Some(theme) = ThemeName::parse(value) {
                self.theme.name = theme;
            }
        } else if let Some(changed) = name.strip_prefix("tui.status.") {
            let now = self.status_parts;
            let kept = StatusPart::ALL.into_iter().filter(|&part| {
                if part.name() == changed {
                    value == "true"
                } else {
                    now.has(part)
                }
            });
            self.status_parts = kept.collect();
        }
    }

    pub(super) fn config_key(&mut self, key: KeyEvent, burst: bool, fx: &mut Vec<AppEffect>) {
        let Some(list) = &mut self.config else {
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
            move_selection(key, &mut list.selected, list.answer.rows.len())
        };
        match step {
            Move::Stay => {}
            Move::Close => self.config = None,
            Move::Choose => {
                if let Some(set) = list.chosen() {
                    let set = Some(set);
                    fx.push(AppEffect::Host(HostRequest::Config { set, list: true }));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
