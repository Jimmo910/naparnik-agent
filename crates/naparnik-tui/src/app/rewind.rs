//! `/rewind` and Esc twice on an empty idle field: the list of the user's messages, then what
//! goes back, then questions about conflicts and other projects. Like the `/resume` list
//! it has the keyboard while it is open; Esc closes it at any step and nothing is changed.

#[cfg(test)]
mod tests;

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::display::sanitize;
use naparnik_core::named_files;
use naparnik_core::rewind::{Choice, Offer};
use ratatui::text::{Line, Span};

use super::approval::Scroll;
use super::lines::{truncate, wrap_all};
use super::resume::{Move, move_selection, pick_rows};
use super::{ANSWER_DELAY, App, AppEffect, DOUBLE_PRESS};
use crate::host::{HostRequest, RewindEntry};
use crate::text;
use crate::theme::Theme;

#[derive(Debug, Default)]
pub(super) struct Rewind {
    dialog: Option<Dialog>,
    /// The first Esc on an empty idle field.
    armed: Option<Instant>,
}

#[derive(Debug)]
struct Dialog {
    step: Step,
    selected: usize,
    paths: Scroll,
    /// Enter held down on the step before does not answer this one: when it was last seen.
    enter: Option<Instant>,
    /// Text was pasted or typed in a burst: Enter chooses nothing until an arrow does.
    text_refused: bool,
}

impl Dialog {
    /// The text may have moved the highlight (`j` is also `о`): back to the first row.
    fn refuse_text(&mut self) {
        self.text_refused = true;
        self.selected = 0;
    }

    /// `true`: the key belongs to text that is not taken.
    fn drops(&mut self, key: KeyEvent, burst: bool, after_text: bool) -> bool {
        match key.code {
            KeyCode::Char(_) if burst => self.refuse_text(),
            KeyCode::Enter if burst && after_text => self.refuse_text(),
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => self.text_refused = false,
            _ => {}
        }
        self.text_refused && matches!(key.code, KeyCode::Char(_) | KeyCode::Enter)
    }
}

#[derive(Debug)]
enum Step {
    /// The newest message first.
    Messages(Vec<RewindEntry>),
    What(Box<Offer>, Vec<Choice>),
    /// The files something else has changed: leave them (first) or overwrite them.
    Conflicts(Box<Offer>, Choice),
    /// Outside the active project. The last field keeps the answer about conflicts.
    Outside(Box<Offer>, Choice, bool),
}

impl Step {
    fn title(&self) -> String {
        match self {
            Self::Messages(_) => text::REWIND_TITLE.to_owned(),
            Self::What(offer, _) => {
                let message = named_files(&offer.point.text);
                let words: Vec<&str> = message.split_whitespace().collect();
                format!("{} {}", text::REWIND_TO, sanitize(&words.join(" ")))
            }
            Self::Conflicts(offer, _) => offer.conflict_lines().join("\n"),
            Self::Outside(offer, _, overwrite) => offer.outside_lines(*overwrite).join("\n"),
        }
    }

    fn rows(&self) -> Vec<String> {
        match self {
            Self::Messages(entries) => entries
                .iter()
                .enumerate()
                .map(|(n, entry)| format!("{}. {}", n + 1, sanitize(&entry.label)))
                .collect(),
            Self::What(_, choices) => choices.iter().map(|c| c.label().to_owned()).collect(),
            Self::Conflicts(..) | Self::Outside(..) => [text::REWIND_LEAVE, text::REWIND_OVERWRITE]
                .map(str::to_owned)
                .into(),
        }
    }

    fn notes(&self) -> Vec<String> {
        match self {
            Self::What(offer, _) => offer.notes(),
            Self::Messages(_) | Self::Conflicts(..) | Self::Outside(..) => Vec::new(),
        }
    }
}

impl Rewind {
    pub(super) fn is_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(super) fn close(&mut self) {
        *self = Self::default();
    }

    pub(super) fn disarm(&mut self) {
        self.armed = None;
    }

    fn open(&mut self, step: Step, now: Option<Instant>) {
        self.dialog = Some(Dialog {
            step,
            selected: 0,
            paths: Scroll::default(),
            enter: now,
            text_refused: false,
        });
    }

    /// Text was pasted while the dialog is open.
    pub(super) fn refuse_text(&mut self) {
        if let Some(dialog) = &mut self.dialog {
            dialog.refuse_text();
        }
    }

    pub(super) fn lines(&self, width: u16, theme: Theme, room: usize) -> Vec<Line<'static>> {
        let Some(dialog) = &self.dialog else {
            return Vec::new();
        };
        let step = &dialog.step;
        let title = step.title();
        let mut out: Vec<Line<'static>> = title
            .lines()
            .map(|line| Line::from(Span::styled(sanitize(line).into_owned(), theme.bold())))
            .collect();
        if matches!(step, Step::Conflicts(..) | Step::Outside(..)) {
            // Both choices and the keys stay in view while the paths scroll.
            let fixed = 3 + usize::from(dialog.text_refused);
            out = dialog.paths.scrolled(
                &wrap_all(out, width),
                room.saturating_sub(fixed),
                theme,
                text::asked_scroll,
            );
        }
        out.extend(pick_rows(&step.rows(), dialog.selected, theme));
        let dim = |line: &str| Line::from(Span::styled(sanitize(line).into_owned(), theme.dim()));
        out.extend(step.notes().iter().map(|note| dim(note)));
        out.push(dim(text::REWIND_KEYS));
        if dialog.text_refused {
            out.push(Line::from(Span::styled(
                text::TEXT_REFUSED,
                theme.warning(),
            )));
        }
        out.into_iter().map(|line| truncate(line, width)).collect()
    }
}

impl App {
    /// The `/resume` and `/rewind` lists are not for a running turn.
    pub(super) fn close_lists(&mut self) {
        (self.resume, self.diff, self.config) = (None, None, None);
        self.rewind.close();
        self.close_themes();
    }

    /// The hint after the first Esc is due.
    pub(super) fn rewind_armed(&self) -> bool {
        let Some(first) = self.rewind.armed else {
            return false;
        };
        self.last_tick
            .is_none_or(|now| now.saturating_duration_since(first) <= DOUBLE_PRESS)
    }

    /// Esc the field left to the app while nothing runs: on an empty field the second press
    /// within [`DOUBLE_PRESS`] opens the list.
    pub(super) fn idle_esc(&mut self, at: Instant, burst: bool, fx: &mut Vec<AppEffect>) {
        // As in a turn, a draft does not keep the command from being stopped.
        let stopped = !burst && self.stop_waiting(fx);
        let kept = stopped || burst || !self.input.is_empty();
        if kept || self.stop_sign_in(fx) {
            self.rewind.disarm();
            return;
        }
        match self.rewind.armed.take() {
            Some(first) if at.saturating_duration_since(first) <= DOUBLE_PRESS => {
                fx.push(AppEffect::Host(HostRequest::RewindList));
            }
            _ => self.rewind.armed = Some(at),
        }
    }

    pub(super) fn rewind_list(&mut self, entries: Vec<RewindEntry>, fx: &mut Vec<AppEffect>) {
        if self.is_occupied() {
            self.note(text::BUSY, self.theme.dim(), fx);
        } else if entries.is_empty() {
            self.note(text::REWIND_NONE, self.theme.dim(), fx);
        } else {
            self.rewind.open(Step::Messages(entries), self.last_key);
        }
    }

    pub(super) fn rewind_offer(&mut self, offer: Box<Offer>, fx: &mut Vec<AppEffect>) {
        if self.is_occupied() {
            self.note(text::BUSY, self.theme.dim(), fx);
            return;
        }
        let choices = offer.choices();
        self.rewind.open(Step::What(offer, choices), self.last_key);
    }

    pub(super) fn rewind_key(
        &mut self,
        key: KeyEvent,
        at: Instant,
        burst: bool,
        fx: &mut Vec<AppEffect>,
    ) {
        let Some(dialog) = &mut self.rewind.dialog else {
            return;
        };
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.rewind.close();
            return;
        }
        if dialog.drops(key, burst, self.paste_guard.dialog_text) || dialog.paths.key(key) {
            return;
        }
        if key.code == KeyCode::Enter {
            let before = dialog.enter.replace(at);
            if burst || before.is_some_and(|t| at.saturating_duration_since(t) < ANSWER_DELAY) {
                return;
            }
        }
        let rows = dialog.step.rows().len();
        match move_selection(key, &mut dialog.selected, rows) {
            Move::Stay => {}
            Move::Close => self.rewind.close(),
            Move::Choose => self.rewind_chosen(at, fx),
        }
    }

    fn rewind_chosen(&mut self, at: Instant, fx: &mut Vec<AppEffect>) {
        let Some(Dialog { step, selected, .. }) = self.rewind.dialog.take() else {
            return;
        };
        match step {
            Step::Messages(entries) => {
                if let Some(entry) = entries.get(selected) {
                    fx.push(AppEffect::Host(HostRequest::RewindOffer(entry.message)));
                }
            }
            Step::What(offer, choices) => {
                let Some(choice) = choices.get(selected).copied() else {
                    return;
                };
                if choice.files() && !offer.plan.conflicts.is_empty() {
                    self.rewind.open(Step::Conflicts(offer, choice), Some(at));
                } else {
                    self.after_conflicts(offer, choice, false, at, fx);
                }
            }
            Step::Conflicts(offer, choice) => {
                self.after_conflicts(offer, choice, selected == 1, at, fx);
            }
            Step::Outside(offer, choice, overwrite) => {
                self.send_rewind(&offer, choice, overwrite, selected == 1, fx);
            }
        }
    }

    fn after_conflicts(
        &mut self,
        offer: Box<Offer>,
        choice: Choice,
        overwrite: bool,
        at: Instant,
        fx: &mut Vec<AppEffect>,
    ) {
        if choice.files() && !offer.outside_lines(overwrite).is_empty() {
            self.rewind
                .open(Step::Outside(offer, choice, overwrite), Some(at));
        } else {
            self.send_rewind(&offer, choice, overwrite, false, fx);
        }
    }

    fn send_rewind(
        &mut self,
        offer: &Offer,
        choice: Choice,
        overwrite: bool,
        outside: bool,
        fx: &mut Vec<AppEffect>,
    ) {
        fx.push(AppEffect::SendOp(offer.request(choice, overwrite, outside)));
        if !choice.conversation() {
            return;
        }
        // The user takes over: the goal would go on at once from the place gone back to.
        self.stop_goal(fx);
        self.conversation = offer.point.place.conversation();
        self.context_usage = None;
        self.status.context_percent = None;
        // The message comes back to be changed and sent again.
        if self.input.is_empty() {
            let text = std::slice::from_ref(&offer.point.text);
            self.input.bring_back(text);
        }
    }
}
