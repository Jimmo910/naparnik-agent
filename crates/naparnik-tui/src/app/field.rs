//! What the input field's keys and lines do in the app beyond sending a message: Ctrl+C, the
//! external editor and the user's own `!` commands.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::protocol::Op;
use ratatui::text::Line;

use super::{ANSWER_GAP, App, AppEffect, BURST_GAP, DOUBLE_PRESS};
use crate::input::{MIN_BURST_CHARS, PasteKind};
use crate::text;

pub(crate) const FAST_CHAR_GAP: Duration = Duration::from_millis(25);
const PASTE_ENTER_GAP: Duration = Duration::from_millis(50);

/// What the reader knows about the other inputs read together with this one.
#[derive(Clone, Copy, Default)]
pub(crate) struct PassContext {
    /// The pass contains text, possibly after the current key.
    pub text_at: Option<Instant>,
    /// Only an edit and a separate Enter, with no continuation.
    pub enter_after_edit: bool,
}

#[derive(Debug, Default)]
pub(super) struct PasteGuard {
    /// During a question the first isolated key can still be the end of a burst.
    dialog_burst: bool,
    /// Consecutive fast insertions for Enter, independent of folding on ticks.
    fast_text: usize,
    /// Only another isolated Enter on the same line may confirm the hint.
    pub(super) retry: Option<(String, Instant)>,
}

impl App {
    /// Waiting for more input and drawing the hint must not eat into the delay.
    pub(crate) fn hint_shown(&mut self, end: Instant) {
        if let Some((_, at)) = &mut self.paste_guard.retry {
            *at = end;
        }
    }

    /// Move only the burst and pending-answer clocks forward by the loop's own work.
    /// The next ready input then has no extra gap, even if a tick runs before it.
    pub(crate) fn exclude_input_work(&mut self, work: Duration) {
        if let Some(at) = &mut self.last_key {
            *at += work;
        }
        if let Some((_, at)) = &mut self.held {
            *at += work;
        }
        if let Some((_, at)) = &mut self.paste_guard.retry {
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
        self.paste_guard.retry = None;
        if let Some(at) = at {
            self.last_key = Some(at);
            self.paste_guard.fast_text = 0;
        }
        self.held = None;
        if let Some(approval) = &mut self.approval {
            approval.pending = None;
        }
        self.paste_noted(text, fx);
    }

    pub(crate) fn in_key_burst(&self, at: Instant) -> bool {
        let gap = if self.dialog_open() {
            ANSWER_GAP
        } else {
            BURST_GAP
        };
        self.last_key
            .is_some_and(|prev| at.saturating_duration_since(prev) < gap)
    }

    /// A second key in the burst cancels a pending answer.
    pub(super) fn key_read(&mut self, at: Instant, fx: &mut Vec<AppEffect>) -> bool {
        let tail = std::mem::take(&mut self.paste_guard.dialog_burst) && self.dialog_open();
        let burst = self.in_key_burst(at) || tail;
        self.last_key = Some(at);
        self.input.burst_key(burst);
        self.send_pending(at, burst, fx);
        burst
    }

    pub(super) fn key_pressed(
        &mut self,
        key: KeyEvent,
        at: Instant,
        pass: PassContext,
        fx: &mut Vec<AppEffect>,
    ) {
        self.flush_paste();
        if key.code != KeyCode::Enter || !key.modifiers.is_empty() || self.dialog_open() {
            self.paste_guard.retry = None;
        }
        let gap = self.last_key.map_or(Duration::MAX, |previous| {
            at.saturating_duration_since(previous)
        });
        let continuing = self.paste_guard.fast_text >= MIN_BURST_CHARS && gap < PASTE_ENTER_GAP;
        let fast_pair = self.paste_guard.fast_text > 0 && gap <= FAST_CHAR_GAP;
        let burst = self.key_read(at, fx);
        self.paste_guard.dialog_burst = gap < ANSWER_GAP
            && self.dialog_open()
            && matches!(key.code, KeyCode::Char(_) | KeyCode::Enter | KeyCode::Tab);
        let burst = match key.code {
            KeyCode::Tab => burst || pass.text_at.is_some(),
            KeyCode::Enter if pass.enter_after_edit && !self.dialog_open() => continuing,
            KeyCode::Enter => burst || pass.text_at.is_some() || continuing || fast_pair,
            _ => burst,
        };
        let before = self.input.text().len();
        if burst && key.code == KeyCode::Tab && key.modifiers.is_empty() && !self.dialog_open() {
            self.quit_armed = None;
            self.rewind.disarm();
            self.input.burst_tab();
        } else {
            self.handle_key(key, at, burst, fx);
        }
        if self.input.text().len() > before && (fast_pair || burst && key.code == KeyCode::Enter) {
            self.input.fast_input = true;
        }
        self.paste_guard.fast_text = if key.code == KeyCode::Tab && !burst {
            0
        } else {
            self.fast_run(key, before, gap, continuing)
        };
    }

    /// Before completion, history, the queue, /find or any command-specific handling.
    /// A newline read with text belongs to the field. It never arms a confirmation.
    pub(super) fn field_guard(
        &mut self,
        key: KeyEvent,
        at: Instant,
        burst: bool,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        use naparnik_core::slash::Command;

        let previous = self.paste_guard.retry.take();
        if burst || !key.modifiers.is_empty() || !matches!(key.code, KeyCode::Enter | KeyCode::Tab)
        {
            return false;
        }
        let line = self.input.expanded_text();
        let enter = key.code == KeyCode::Enter;
        if !line.trim_start().starts_with('/') && !line.starts_with('!') {
            return enter
                && self.input.fast_input
                && !line.trim().is_empty()
                && self.confirm_input(line, previous, at, text::MESSAGE_RETRY, fx);
        }
        if enter && self.path_enter(&line, fx) {
            return true;
        }
        let pasted = self.input.pasted_command();
        if !self.input.fast_input && pasted.is_none() {
            return false;
        }
        let selected = self.input.command_completion().unwrap_or(&line);
        let command = self.parse(selected);
        if matches!(command, Some(Command::Files(_))) && pasted == Some(PasteKind::Marked) {
            self.note(text::FILE_TYPED, self.theme.warning(), fx);
            return true;
        }
        if !self.input.fast_input && matches!(command, Some(Command::Unknown(_))) {
            return false;
        }
        if line.trim_end().contains('\n') {
            self.note(text::COMMAND_LINE, self.theme.warning(), fx);
            return true;
        }
        if !enter {
            self.note(text::COMMAND_RETRY, self.theme.warning(), fx);
            return true;
        }
        self.confirm_input(line, previous, at, text::COMMAND_RETRY, fx)
    }

    fn confirm_input(
        &mut self,
        line: String,
        previous: Option<(String, Instant)>,
        at: Instant,
        hint: &str,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        if previous.is_some_and(|(old, shown)| {
            old == line && at.saturating_duration_since(shown) >= super::ANSWER_DELAY
        }) {
            return false;
        }
        self.paste_guard.retry = Some((line, at));
        self.note(hint, self.theme.warning(), fx);
        true
    }

    /// Only Enter gets the wider window. After a fast line even a short
    /// fragment or a newline on its own can continue the paste.
    fn fast_run(&self, key: KeyEvent, before: usize, gap: Duration, continuing: bool) -> usize {
        if self.input.looks_pasted() || (continuing && !self.input.is_empty()) {
            return MIN_BURST_CHARS;
        }
        if self.input.text().len() <= before
            || !matches!(key.code, KeyCode::Char(_) | KeyCode::Tab | KeyCode::Enter)
        {
            return 0;
        }
        if gap <= FAST_CHAR_GAP {
            self.paste_guard.fast_text + 1
        } else {
            1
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
