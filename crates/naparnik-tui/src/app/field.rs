//! What the input field's keys and lines do in the app beyond sending a message: Ctrl+C, the
//! external editor and the user's own `!` commands.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::protocol::Op;
use ratatui::text::Line;

use super::{App, AppEffect, BURST_GAP, DOUBLE_PRESS};
use crate::text;

/// A terminal can pause between pasted lines for longer than the usual gap between keys.
const ENTER_QUIET: Duration = Duration::from_millis(50);

impl App {
    /// Ctrl+C: interrupts a turn (a second press within [`DOUBLE_PRESS`] while the turn still
    /// runs quits); gives up a command whose message is being prepared; when idle clears the field;
    /// on an empty idle field the second press within [`DOUBLE_PRESS`] quits. A first press that can
    /// be followed by a quitting one shows a hint in the status line.
    pub(super) fn ctrl_c(&mut self, fx: &mut Vec<AppEffect>) {
        let busy = self.turn.is_some();
        if !busy && self.stop_waiting(fx) {
            return;
        }
        if !busy && !self.input.is_empty() {
            self.quit_armed = None;
            self.input.discard();
            return;
        }
        if !busy && self.stop_sign_in(fx) {
            return;
        }
        let now = self.last_tick;
        let within = |first: Option<Instant>| match (first, now) {
            (Some(first), Some(now)) => now.saturating_duration_since(first) <= DOUBLE_PRESS,
            // No clock (no tick yet): a second press counts.
            _ => true,
        };
        match self.quit_armed.take() {
            Some(first) if within(first) => fx.push(AppEffect::Quit),
            _ => {
                self.quit_armed = Some(now);
                if busy {
                    fx.push(AppEffect::SendOp(Op::Interrupt));
                }
            }
        }
    }

    /// `true` while the "press Ctrl+C again" hint is due.
    pub fn quit_armed(&self) -> bool {
        match (self.quit_armed, self.last_tick) {
            (Some(Some(first)), Some(now)) => now.saturating_duration_since(first) <= DOUBLE_PRESS,
            (Some(_), _) => true,
            (None, _) => false,
        }
    }

    /// Only a held Enter needs a longer wait, both on a tick and before the next key.
    fn burst_gap(&self) -> Duration {
        if self.input.enter_pending() {
            ENTER_QUIET
        } else {
            BURST_GAP
        }
    }

    /// Returns whether this key continues the burst. A continuing burst cancels a pending answer.
    pub(super) fn key_read(&mut self, at: Instant, fx: &mut Vec<AppEffect>) -> bool {
        let burst = self
            .last_key
            .is_some_and(|prev| at.saturating_duration_since(prev) < self.burst_gap());
        self.last_key = Some(at);
        self.resolve_enter(burst, fx);
        self.send_pending(at, burst, fx);
        burst
    }

    /// Moving or editing ends the run of inserted text. A Tab or a control character
    /// can itself be part of a paste. Only an actual recall starts a new run on Up.
    pub(super) fn field_key(&mut self, key: KeyEvent, burst: bool) -> Option<KeyEvent> {
        use KeyCode::{Backspace, Down, Enter, Left, Right, Tab, Up};

        if matches!(key.code, Backspace | Tab | Left | Right | Up | Down) {
            self.input.burst_over();
        }
        if !burst || key.code != Enter || !key.modifiers.is_empty() {
            return Some(key);
        }
        if self.input.hold_enter() {
            return None;
        }
        Some(KeyEvent::new(Enter, KeyModifiers::SHIFT))
    }

    pub(super) fn end_burst(&mut self, now: Instant, fx: &mut Vec<AppEffect>) {
        let quiet = |key| now.saturating_duration_since(key) >= self.burst_gap();
        if self.last_key.is_some_and(quiet) {
            self.resolve_enter(false, fx);
        }
    }

    /// Finish marking pasted text before a send, including its resource mentions. A key
    /// meant for the field must never answer a dialog that opened while it waited.
    pub(super) fn resolve_enter(&mut self, continued: bool, fx: &mut Vec<AppEffect>) {
        let enter = self.input.take_enter();
        self.input.burst_key(continued);
        if !enter {
            return;
        }
        let modifiers = if continued || self.dialog_open() {
            KeyModifiers::SHIFT
        } else {
            KeyModifiers::NONE
        };
        let key = KeyEvent::new(KeyCode::Enter, modifiers);
        if let super::InputAction::Submit(message) = self.input.handle_key(key) {
            self.submit_noted(message, fx);
        }
    }

    /// Any other key the field leaves: Ctrl+G opens the external editor.
    pub(super) fn other_key(&mut self, key: KeyEvent, fx: &mut Vec<AppEffect>) {
        self.quit_armed = None;
        if key.code == KeyCode::Char('g') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.edit_externally(fx);
        }
    }

    /// Ctrl+G: the field's text goes to the external editor; not while a turn runs.
    fn edit_externally(&mut self, fx: &mut Vec<AppEffect>) {
        if self.turn.is_some() {
            self.note(text::EDITOR_BUSY, self.theme.dim(), fx);
        } else {
            fx.push(AppEffect::Edit(self.input.expanded_text()));
        }
    }

    /// `!command`: runs without a question; its call shows it, so it is not echoed.
    pub(super) fn run_shell(&mut self, command: &str, fx: &mut Vec<AppEffect>) {
        if command.is_empty() {
            self.note(text::SHELL_EMPTY, self.theme.warning(), fx);
            return;
        }
        self.keep_startup();
        self.history(vec![Line::default()], fx);
        self.follow_transcript_tail();
        fx.push(AppEffect::SendOp(Op::UserCommand {
            command: command.to_owned(),
        }));
    }
}
