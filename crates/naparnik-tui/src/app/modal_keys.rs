//! Keyboard routing for the approval dialog, the trust question and the session picker.

use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::protocol::{Event, Op};

use super::trust::Answer;
use super::{
    ANSWER_DELAY, ANSWER_GAP, App, AppEffect, ApprovalPrompt, LETTER_GAP, Outcome, Picked,
};
use crate::host::HostRequest;

#[cfg(test)]
mod timing;

/// An early tick leaves the answer in place. A second press in the gap or a
/// hidden dialog cancels it before the key can be consumed by e.g. scrolling.
fn take_answer<T>(
    pending: &mut Option<T>,
    now: Instant,
    cancel: bool,
    timing: impl FnOnce(&T) -> (KeyCode, Instant),
) -> Option<T> {
    if cancel {
        *pending = None;
        return None;
    }
    let (code, at) = timing(pending.as_ref()?);
    let wait = match code {
        KeyCode::Char(c) if c.is_alphanumeric() => LETTER_GAP,
        _ => ANSWER_GAP,
    };
    pending.take_if(|_| now.saturating_duration_since(at) >= wait)
}

impl App {
    /// Opens the dialog of an [`Event::ApprovalRequested`] or an [`Event::Question`]; any other
    /// event does nothing.
    pub(super) fn open_approval(&mut self, event: Event) {
        let Event::ApprovalRequested {
            request_id,
            call_id,
            kind,
            summary,
            risk,
            reason,
            preview,
            agent,
            always,
            ..
        } = event
        else {
            return self.open_question(event);
        };
        let tool = self.tools.asker(call_id.as_deref(), &summary);
        let prompt = ApprovalPrompt::new(request_id, kind, summary, risk, reason, preview, tool);
        self.approval = Some(prompt.about_agent(agent).always_for(always));
    }

    /// Some dialog has the keyboard.
    pub(crate) fn dialog_open(&self) -> bool {
        self.approval.is_some()
            || self.files.busy()
            || self.trust.is_some()
            || self.resume.is_some()
            || self.rewind.is_open()
            || self.diff.is_some()
            || self.themes.is_some()
            || self.config.is_some()
    }

    /// Pasted text: to the approval's comment, else to the input field unless a dialog is open.
    pub(super) fn paste(&mut self, text: &str) {
        if let Some(approval) = &mut self.approval {
            approval.paste(text);
        } else if self.rewind.is_open() {
            self.rewind.refuse_text();
        } else if !self.dialog_open() {
            self.rewind.disarm();
            self.input.paste(text);
        }
    }

    /// Gives the key to the dialog on the screen; `false`: none is open.
    pub(super) fn dialog_key(
        &mut self,
        key: KeyEvent,
        at: Instant,
        burst: bool,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        if self.approval.is_some() {
            // Keys meant for the approval must not answer the trust question under it.
            if let Some(trust) = &mut self.trust {
                trust.select_leave();
            }
            self.approval_key(key, at, burst, fx);
        } else if !burst && self.may_answer(key) {
            self.held = Some((key, at));
        } else {
            return self.window_key(key, at, burst, fx);
        }
        true
    }

    /// The key would answer a question of a window (the approval has a rule of its own): pasted
    /// text that the terminal types as keys may begin with it, so it waits in `held` first.
    fn may_answer(&self, key: KeyEvent) -> bool {
        let chord = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let asks_enter = self.files.asking() || self.trust.is_some() || self.rewind.is_open();
        let asks_letter = self.resume.as_ref().is_some_and(|list| list.deleting);
        match key.code {
            KeyCode::Enter => asks_enter,
            KeyCode::Char(_) => asks_letter && !chord,
            _ => false,
        }
    }

    /// Gives the key held back to its window once no other key followed it at once.
    fn send_held(&mut self, now: Instant, burst: bool, fx: &mut Vec<AppEffect>) {
        let typed = take_answer(&mut self.held, now, burst, |(key, at)| (key.code, *at));
        // The question may be gone or under an approval by now.
        if let Some((key, at)) = typed
            && self.approval.is_none()
            && self.may_answer(key)
        {
            self.window_key(key, at, false, fx);
        }
    }

    /// Gives the key to the window that is open, but for the approval; `false`: none is.
    fn window_key(
        &mut self,
        key: KeyEvent,
        at: Instant,
        burst: bool,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        if self.files.busy() {
            self.file_window(key, at, burst, fx);
        } else if self.trust.is_some() {
            self.trust_key(key, burst, fx);
        } else if self.resume.is_some() {
            self.resume_key(key, burst, fx);
        } else if self.rewind.is_open() {
            self.rewind_key(key, at, burst, fx);
        } else if self.diff.is_some() {
            self.diff_key(key);
        } else if self.themes.is_some() {
            self.theme_key(key, burst, fx);
        } else if self.config.is_some() {
            self.config_key(key, burst, fx);
        } else {
            return false;
        }
        true
    }

    fn trust_key(&mut self, key: KeyEvent, burst: bool, fx: &mut Vec<AppEffect>) {
        // Enter in a burst is a line break of pasted text.
        if burst && key.code == KeyCode::Enter {
            return;
        }
        let Some(trust) = &mut self.trust else {
            return;
        };
        match trust.key(key) {
            Answer::Open => return,
            Answer::Left => {}
            Answer::Given(yes) => fx.push(AppEffect::Host(HostRequest::TrustAnswer(yes))),
        }
        self.trust = None;
    }

    pub(super) fn send_pending(&mut self, now: Instant, burst: bool, fx: &mut Vec<AppEffect>) {
        self.send_held(now, burst, fx);
        let Some(approval) = &mut self.approval else {
            return;
        };
        // A hidden dialog cancels an answer that would approve it; a refusal of a command whose
        // end is still to be scrolled to stands while its dialog is in sight.
        let cancel = burst || (!approval.on_screen.get() && !approval.refusal_stands());
        if let Some((decision, ..)) =
            take_answer(&mut approval.pending, now, cancel, |(_, code, at)| {
                (*code, *at)
            })
        {
            self.answer_dialog(decision, fx);
        }
    }

    pub(super) fn approval_key(
        &mut self,
        key: KeyEvent,
        at: Instant,
        burst: bool,
        fx: &mut Vec<AppEffect>,
    ) {
        let Some(approval) = &mut self.approval else {
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // The dialog has the keyboard: nothing reaches the input field meanwhile.
        if key.code == KeyCode::Char('c') && ctrl {
            self.close_dialog(fx);
            if self.turn.is_some() {
                self.ctrl_c(fx);
            } else {
                fx.push(AppEffect::SendOp(Op::Interrupt));
            }
            return;
        }
        if approval.blocks_slash(key) || approval.scroll_key(key) {
            return;
        }
        // The end of a command is not on screen yet: a refusal is taken as with the whole
        // question in sight; text, a key that would approve and anything else only get the hint
        // to scroll ([`ApprovalPrompt::clipped_key`]).
        let clipped = !approval.on_screen.get();
        if clipped && (burst || approval.comment.is_some() || !approval.refusal_key(key)) {
            approval.clipped_key(key, burst);
            return;
        }
        let shown = approval.shown_at.get().unwrap_or(at);
        if !clipped {
            approval.shown_at.set(Some(shown));
        }
        if at.saturating_duration_since(shown) < ANSWER_DELAY
            && (!burst || approval.comment.is_some())
        {
            return;
        }
        if approval.guard_comment(key, at, burst) {
            return;
        }
        if burst {
            if key.code != KeyCode::Enter || self.paste_guard.dialog_char.is_some() {
                approval.burst_key(key);
            }
            return;
        }
        if let Outcome::Decided(decision) = approval.key(key) {
            approval.pending = Some((decision, key.code, at));
            // The answer belongs to the dialog in sight now, whatever was drawn before.
            approval.hidden.set(false);
        }
    }

    pub(super) fn resume_key(&mut self, key: KeyEvent, burst: bool, fx: &mut Vec<AppEffect>) {
        let Some(list) = &mut self.resume else {
            return;
        };
        let rules = list.rules;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        // Pasted text neither chooses nor answers the question about a deletion.
        if burst && (key.code == KeyCode::Enter || list.deleting) {
            return;
        }
        if list.held_back(key, &self.removing) {
            return;
        }
        let picked = if key.code == KeyCode::Char('c') && ctrl {
            Picked::Closed
        } else {
            list.handle_key(key)
        };
        match picked {
            Picked::Open => {}
            Picked::Closed => self.resume = None,
            Picked::Chosen(entry) if rules => self.open_rules(&entry.path, fx),
            Picked::Chosen(entry) => self.resume_session(entry, fx),
            Picked::Delete(path) => self.ask_removal(path, fx),
            Picked::Archive(path) => fx.push(AppEffect::Host(HostRequest::ArchiveSession(path))),
        }
    }
}
