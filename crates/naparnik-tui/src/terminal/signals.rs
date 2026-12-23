//! The TUI's side of [`crate::notify`]: the focus reports of the terminal, the state of the app
//! turned into what is written, and the title and the reporting undone on every way out
//! ([`super::restore`]).

use std::sync::atomic::{AtomicU8, Ordering};

use crossterm::event::Event as TermEvent;

use crate::app::App;
use crate::notify::{Cmd, Notifier};

const TITLE: u8 = 8;
const FOCUS: u8 = 16;

/// The title and the signals of one screen.
#[derive(Debug, Default)]
pub(super) struct Signals {
    notifier: Option<Notifier>,
    /// Whether the window has the focus; `None` until the terminal reports it.
    pub(super) focused: Option<bool>,
}

impl Signals {
    /// Switches `notifier` on; `state` remembers what [`leave`] has to undo.
    pub(super) fn start(&mut self, mut notifier: Notifier, state: &AtomicU8) -> Vec<Cmd> {
        let mut out = notifier.start();
        // The flags before the writes, so a partly written switch-on is undone as well.
        if notifier.titled() {
            state.fetch_or(TITLE, Ordering::SeqCst);
        }
        if notifier.signals() {
            state.fetch_or(FOCUS, Ordering::SeqCst);
            out.push(Cmd::ReportFocus(true));
        }
        self.notifier = Some(notifier);
        out
    }

    /// The same again after another program had the terminal ([`leave`] had undone it).
    pub(super) fn resume(&mut self, state: &AtomicU8) -> Vec<Cmd> {
        let notifier = self.notifier.take();
        notifier.map_or_else(Vec::new, |notifier| self.start(notifier, state))
    }

    /// What to write after the app has taken an input.
    pub(super) fn update(&mut self, app: &App) -> Vec<Cmd> {
        let Some(notifier) = &mut self.notifier else {
            return Vec::new();
        };
        let question = app.approval.as_ref().map(|approval| approval.request_id);
        let busy = app.is_busy() || app.goes_on();
        notifier.update(busy, question, app.turn_elapsed(), self.focused)
    }
}

/// Remembers a focus report. It is no input of the app, so it can never be typed into the field.
pub(super) fn note_focus(focused: &mut Option<bool>, event: &TermEvent) {
    match event {
        TermEvent::FocusGained => *focused = Some(true),
        TermEvent::FocusLost => *focused = Some(false),
        _ => {}
    }
}

/// The next [`leave`] does not touch the title. The console of Windows does not tell the terminal a
/// title it had, was emptied of and got again, so for a program we wait for it stays.
pub(super) fn keep_title(state: &AtomicU8) {
    state.fetch_and(!TITLE, Ordering::SeqCst);
}

/// Undoes what [`Signals::start`] switched on, once; other bits of `state` stay.
pub(super) fn leave(state: &AtomicU8, mut write: impl FnMut(&Cmd)) {
    let before = state.fetch_and(!(TITLE | FOCUS), Ordering::SeqCst);
    if before & FOCUS != 0 {
        write(&Cmd::ReportFocus(false));
    }
    if before & TITLE != 0 {
        write(&Cmd::RestoreTitle);
    }
}

#[cfg(test)]
mod tests;
