//! What the input field's keys and lines do in the app beyond sending a message: Ctrl+C, the
//! external editor and the user's own `!` commands.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::protocol::Op;
use ratatui::text::Line;

use super::{ANSWER_DELAY, ANSWER_GAP, App, AppEffect, BURST_GAP, DOUBLE_PRESS};
use crate::input::PasteKind;
use crate::text;

/// A letter or digit may be the first character of a longer piece of text.
pub(crate) const LETTER_GAP: Duration = Duration::from_millis(200);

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
    /// A line break following text is distinct from a repeating Enter key.
    pub(super) dialog_char: Option<char>,
    /// Text can continue through several line breaks or tabs.
    pub(super) dialog_text: bool,
    /// A line break in the draft can explain the next step without arming a retry.
    line_hint: Option<&'static str>,
    drawing_hint: bool,
    /// Only another isolated Enter on the same line may confirm the hint.
    pub(super) retry: Option<Retry>,
}

#[derive(Debug)]
pub(super) struct Retry {
    line: String,
    shown: Instant,
    /// Separators to restore if the next part of the text arrives.
    breaks: usize,
}

impl App {
    /// Waiting for more input and drawing the hint must not eat into the delay.
    pub(crate) fn hint_shown(&mut self, end: Instant) {
        if std::mem::take(&mut self.paste_guard.drawing_hint)
            && let Some(retry) = &mut self.paste_guard.retry
        {
            retry.shown = end;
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
        if let Some((_, _, at)) = self.approval.as_mut().and_then(|a| a.pending.as_mut()) {
            *at += work;
        }
    }

    pub(super) fn marked_paste(
        &mut self,
        text: &str,
        at: Option<Instant>,
        fx: &mut Vec<AppEffect>,
    ) {
        self.paste_guard.line_hint = None;
        self.paste_guard.dialog_char = None;
        self.paste_guard.dialog_text = false;
        self.paste_guard.retry = None;
        if let Some(at) = at {
            self.last_key = Some(at);
        } else if self.approval.as_ref().is_some_and(|a| a.comment.is_some()) {
            self.last_key = self.last_key.max(self.last_tick);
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
        // A new key also ends the wait for a letter that is still too early to release.
        self.held = None;
        if let Some(approval) = &mut self.approval {
            approval.pending = None;
        }
        burst
    }

    pub(super) fn lost_key(&mut self, at: Instant, fx: &mut Vec<AppEffect>) {
        self.continue_dialog_text();
        self.key_read(at, fx);
        self.paste_guard.dialog_char = Some(char::REPLACEMENT_CHARACTER);
        self.paste_guard.dialog_text = true;
    }

    /// More text belongs to the same input. Check before a key can release a waiting answer.
    fn pending_text(&mut self, key: KeyEvent) -> bool {
        let chord = KeyModifiers::CONTROL | KeyModifiers::ALT;
        let printable = matches!(key.code, KeyCode::Char(c) if !c.is_control())
            && (!key.modifiers.intersects(chord) || key.modifiers.contains(chord));
        (printable || line_break(key)) && self.continue_dialog_text()
    }

    fn continue_dialog_text(&mut self) -> bool {
        if let Some(approval) = &mut self.approval
            && let Some((_, code, _)) = approval.pending.take()
        {
            if code == KeyCode::Enter {
                approval.continue_comment();
            }
            self.held = None;
            return true;
        }
        self.held.take().is_some()
    }

    /// A character may have moved a highlight even when no answer is pending.
    fn after_dialog_text(&self, gap: Duration) -> bool {
        self.paste_guard.dialog_text
            && gap < LETTER_GAP
            && (self.approval.is_some()
                || self.trust.is_some()
                || self.rewind.is_open()
                || self.files.asking()
                || self.themes.is_some()
                || self.config.is_some()
                || self.resume.as_ref().is_some_and(|list| list.deleting))
    }

    fn tab_in_text(&self, key: KeyEvent, gap: Duration, burst: bool) -> bool {
        let Some(prompt) = &self.approval else {
            return burst;
        };
        if prompt.comment_tab_after_refusal(key) {
            // After a pause, App::held checks for text following Tab.
            return gap < ANSWER_DELAY;
        }
        burst || (prompt.comment_tab(key) && self.after_dialog_text(gap))
    }

    fn continue_draft(&mut self, key: KeyEvent, pass: PassContext) {
        if self.dialog_open() || self.input.cursor() != self.input.text().len() {
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let text = match key.code {
            KeyCode::Char(c) => ctrl == alt || (ctrl && matches!(c, 'j' | 'J')),
            KeyCode::Enter | KeyCode::Tab => pass.text_at.is_some(),
            _ => false,
        };
        if !text {
            return;
        }
        if let Some(count) = self.files.pending_breaks()
            && self.input.pace().came_fast()
        {
            self.input.continue_lines(count);
        } else if let Some(retry) = &self.paste_guard.retry
            && retry.breaks > 0
            && retry.line == self.input.expanded_text()
        {
            self.input.continue_lines(retry.breaks);
            self.paste_guard.retry = None;
        }
    }

    pub(super) fn key_pressed(
        &mut self,
        key: KeyEvent,
        at: Instant,
        pass: PassContext,
        fx: &mut Vec<AppEffect>,
    ) {
        self.paste_guard.line_hint = None;
        // A separate Enter waits for the offer. Further text still extends the draft.
        if self.files.inspecting()
            && key.code == KeyCode::Enter
            && key.modifiers.is_empty()
            && pass.text_at.is_none()
            && !self.dialog_open()
            && !self.in_key_burst(at)
        {
            self.files.wait_for_path(at);
            return;
        }
        self.continue_draft(key, pass);
        self.files.stop_inspection();
        if self.last_key.is_none() {
            self.input.pace().break_run();
        }
        if key.code != KeyCode::Enter || !key.modifiers.is_empty() || self.dialog_open() {
            self.paste_guard.retry = None;
        }
        let gap = self.last_key.map_or(Duration::MAX, |previous| {
            at.saturating_duration_since(previous)
        });
        let continuing = self.input.pace().continuing(at);
        let continued = self.pending_text(key);
        let burst = self.key_read(at, fx) || continued;
        self.paste_guard.dialog_burst = gap < ANSWER_GAP
            && self.dialog_open()
            && matches!(key.code, KeyCode::Char(_) | KeyCode::Enter | KeyCode::Tab);
        let burst = match key.code {
            KeyCode::Left | KeyCode::Right if self.files.asking() => {
                gap < ANSWER_GAP || pass.text_at.is_some()
            }
            KeyCode::Tab => pass.text_at.is_some() || self.tab_in_text(key, gap, burst),
            KeyCode::Enter if self.paste_guard.retry.is_some() => pass.text_at.is_some(),
            KeyCode::Enter if pass.enter_after_edit && !self.dialog_open() => continuing,
            KeyCode::Enter => burst || pass.text_at.is_some() || self.input.pace().together(at),
            _ => burst,
        };
        let after_text = self.after_dialog_text(gap);
        let burst = if !line_break(key) {
            burst
        } else if self.approval.as_ref().is_some_and(|a| a.comment.is_some()) {
            // After a quiet interval, a separate Enter reviews even a fast run of text.
            continued || pass.text_at.is_some() || gap < ANSWER_DELAY
        } else {
            burst || after_text
        };
        let before = self.input.text().len();
        if burst && key.code == KeyCode::Tab && key.modifiers.is_empty() && !self.dialog_open() {
            self.quit_armed = None;
            self.rewind.disarm();
            self.input.burst_tab();
        } else {
            self.handle_key(key, at, burst, fx);
        }
        self.paste_guard.dialog_char = match key.code {
            KeyCode::Char(c) if self.dialog_open() && !line_break(key) => Some(c),
            _ => None,
        };
        self.paste_guard.dialog_text = self.paste_guard.dialog_char.is_some()
            || (after_text && (line_break(key) || key.code == KeyCode::Tab));
        self.record_insert(key, before, at, burst, continuing);
    }

    fn record_insert(
        &mut self,
        key: KeyEvent,
        before: usize,
        at: Instant,
        burst: bool,
        continuing: bool,
    ) {
        if self.input.text().len() > before
            && (matches!(key.code, KeyCode::Char(_))
                || burst && matches!(key.code, KeyCode::Tab | KeyCode::Enter))
        {
            if key.code == KeyCode::Enter && key.modifiers.is_empty() && before > 0 {
                self.paste_guard.line_hint = Some(text::JOINED_ENTER);
            }
            let count = if key.code == KeyCode::Tab {
                self.input.text().len() - before
            } else {
                1
            };
            for _ in 0..count {
                self.input.pace().insert(at, key.code == KeyCode::Enter);
            }
        } else if !continuing || (key.code == KeyCode::Tab && !burst) {
            self.input.pace().break_run();
        }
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

        if burst || !key.modifiers.is_empty() || !matches!(key.code, KeyCode::Enter | KeyCode::Tab)
        {
            self.paste_guard.retry = None;
            return false;
        }
        if self.input.selecting_path() {
            return false;
        }
        let line = self.input.expanded_text();
        if key.code == KeyCode::Enter
            && (self.input.pace().just_returned(at) || self.path_enter(&line, at, fx))
        {
            return true;
        }
        if self.input.pasted_command() == Some(PasteKind::Marked)
            && matches!(
                self.parse(self.input.command_completion().unwrap_or(&line)),
                Some(Command::Files(_))
            )
        {
            self.note(text::FILE_TYPED, self.theme.warning(), fx);
            return true;
        }
        let command = line.starts_with('!')
            || (line.trim_start().starts_with('/')
                && !naparnik_core::slash::files::slash_message(&line, &self.workmate.catalog));
        if key.code == KeyCode::Tab
            || line.trim().is_empty()
            || !self.input.pace().needs_confirmation(&line, command)
        {
            return false;
        }
        let hint = if command {
            text::COMMAND_RETRY
        } else {
            text::MESSAGE_RETRY
        };
        self.confirm_line(line, at, hint, 1, fx)
    }

    /// Only fast input carries separators from the file check into the retry.
    pub(super) fn confirm_input(
        &mut self,
        line: String,
        (at, count): (Instant, usize),
        hint: &str,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        let breaks = if self.input.pace().came_fast() {
            count
        } else {
            0
        };
        self.confirm_line(line, at, hint, breaks, fx)
    }

    fn confirm_line(
        &mut self,
        line: String,
        at: Instant,
        hint: &str,
        breaks: usize,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        if let Some(retry) = &mut self.paste_guard.retry
            && retry.line == line
        {
            if at.saturating_duration_since(retry.shown) < super::ANSWER_DELAY {
                // A hand-typed path starts with no separators and stays editable in place.
                if retry.breaks > 0 {
                    retry.breaks += 1;
                }
                return true;
            }
            self.paste_guard.retry = None;
            return false;
        }
        self.paste_guard.retry = Some(Retry {
            line,
            shown: at,
            breaks,
        });
        self.paste_guard.drawing_hint = true;
        self.note(hint, self.theme.warning(), fx);
        true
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

    pub(super) fn field_hint(&self) -> Option<&'static str> {
        if self.quit_armed() {
            Some(text::STATUS_QUIT_HINT)
        } else if self.dialog_open() {
            None
        } else if self.files.inspecting() {
            Some(naparnik_core::slash::files::text::CHECKING_PATH)
        } else {
            self.paste_guard.line_hint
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

    pub(super) fn tick_field(&mut self, now: Instant, fx: &mut Vec<AppEffect>) {
        self.send_pending(now, false, fx);
        if let Some(warning) = self.input.history_warning() {
            self.note(warning, self.theme.warning(), fx);
        }
        // No key followed the last one at once: a paste typed as keys has ended.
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

pub(super) fn line_break(key: KeyEvent) -> bool {
    key.code == KeyCode::Enter
        || (key.modifiers == KeyModifiers::CONTROL && matches!(key.code, KeyCode::Char('j' | 'J')))
}
