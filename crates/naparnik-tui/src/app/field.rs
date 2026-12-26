//! What the input field's keys and lines do in the app beyond sending a message: Ctrl+C, the
//! external editor and the user's own `!` commands.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::protocol::Op;
use ratatui::text::Line;

use super::{App, AppEffect, BURST_GAP, DOUBLE_PRESS};
use crate::text;

const PASTE_ENTER_GAP: Duration = Duration::from_millis(50);

impl App {
    /// Move only the burst and pending-answer clocks forward by the loop's own work.
    /// The next ready input then has no extra gap, even if a tick runs before it.
    pub(crate) fn exclude_input_work(&mut self, work: Duration) {
        if let Some(at) = &mut self.last_key {
            *at += work;
        }
        if let Some((_, at)) = &mut self.held {
            *at += work;
        }
        if let Some((_, at)) = self.approval.as_mut().and_then(|a| a.pending.as_mut()) {
            *at += work;
        }
    }

    pub(super) fn marked_paste(
        &mut self,
        text: &str,
        at: Option<Instant>,
        fx: &mut Vec<AppEffect>,
    ) {
        if let Some(at) = at {
            self.last_key = Some(at);
            self.fast_text = false;
            self.send_pending(at, true, fx);
        }
        self.paste_noted(text, fx);
    }

    /// A second key in the burst cancels a pending answer.
    pub(super) fn key_read(&mut self, at: Instant, fx: &mut Vec<AppEffect>) -> bool {
        let burst = self
            .last_key
            .is_some_and(|prev| at.saturating_duration_since(prev) < BURST_GAP);
        self.last_key = Some(at);
        self.input.burst_key(burst);
        self.send_pending(at, burst, fx);
        burst
    }

    pub(super) fn key_pressed(
        &mut self,
        key: KeyEvent,
        at: Instant,
        with_text: bool,
        fx: &mut Vec<AppEffect>,
    ) {
        let protect = self.protect_key(key, at, with_text);
        let burst = self.key_read(at, fx) || protect;
        if burst && key.code == KeyCode::Tab && key.modifiers.is_empty() && !self.dialog_open() {
            self.quit_armed = None;
            self.rewind.disarm();
            self.input.burst_tab();
        } else {
            self.handle_key(key, at, burst, fx);
        }
        self.fast_text = self.input.looks_pasted();
    }

    /// Look ahead within the pass. Only Enter has a longer window across passes,
    /// so ordinary typing and the marking of pasted mentions keep their usual gap.
    fn protect_key(&self, key: KeyEvent, at: Instant, with_text: bool) -> bool {
        match key.code {
            KeyCode::Tab => with_text,
            KeyCode::Enter => {
                with_text
                    || (self.fast_text
                        && self.last_key.is_some_and(|prev| {
                            at.saturating_duration_since(prev) < PASTE_ENTER_GAP
                        }))
            }
            _ => false,
        }
    }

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

    /// No key followed the last one at once: a paste typed as keys has ended.
    pub(super) fn end_burst(&mut self, now: Instant) {
        let quiet = |key| now.saturating_duration_since(key) >= BURST_GAP;
        if self.last_key.is_some_and(quiet) {
            self.input.burst_over();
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
