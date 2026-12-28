//! Scrolling the dialogue with the wheel and the keyboard, and whether the TUI has the mouse.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::draw::history_height;
use super::{App, AppEffect};
use crate::text;

/// Rows of one notch of the wheel.
pub const WHEEL_ROWS: usize = 3;

impl App {
    /// Whether the TUI takes the mouse; [`crate::terminal::AdaptiveTerminal`] starts by it.
    pub fn set_mouse(&mut self, on: bool) {
        self.mouse.off = !on;
    }

    pub fn mouse(&self) -> bool {
        !self.mouse.off
    }

    /// `/mouse`: the other way round for the rest of the session.
    pub(super) fn switch_mouse(&mut self, fx: &mut Vec<AppEffect>) {
        let on = !self.mouse();
        self.set_mouse(on);
        fx.push(AppEffect::Mouse(on));
        let note = if on { text::MOUSE_ON } else { text::MOUSE_OFF };
        self.note(note, self.theme.dim(), fx);
    }

    /// A notch of the wheel: the long text of an open dialog, else the dialogue. It is never an
    /// answer or a choice, and the input field and its popup do not see it.
    pub(super) fn wheel(&mut self, down: bool) {
        if let Some(approval) = &self.approval
            && approval.scroll.wheel(down)
        {
            return;
        }
        if self.approval.is_none()
            && let Some(trust) = &self.trust
            && trust.wheel(down)
        {
            return;
        }
        if let Some(view) = &mut self.diff {
            view.wheel(down);
            return;
        }
        let rows = isize::try_from(WHEEL_ROWS).unwrap_or(isize::MAX);
        self.scroll_transcript(if down { rows } else { -rows });
    }

    /// A key for what is shown, not for the input field: a copy of the selection, scrolling, or
    /// Ctrl+B for the running command.
    pub(super) fn view_key(&mut self, key: KeyEvent, fx: &mut Vec<AppEffect>) -> bool {
        self.selection_key(key, fx) || self.scroll_key(key) || self.background_key(key, fx)
    }

    /// The scrolling keys; `false`: not one of them. An open dialog keeps its own keys (PgUp/PgDn
    /// and the arrows); it has no use for Ctrl+Home/End, so the way back to the end works there.
    fn scroll_key(&mut self, key: KeyEvent) -> bool {
        if !self.adaptive_screen() {
            return false;
        }
        let dialog = self.dialog_open();
        let page = || isize::try_from(history_height(self)).unwrap_or(isize::MAX);
        let rows = match (key.code, key.modifiers) {
            (KeyCode::Home, KeyModifiers::CONTROL) => isize::MIN,
            (KeyCode::End, KeyModifiers::CONTROL) => isize::MAX,
            _ if dialog => return false,
            (KeyCode::PageUp, KeyModifiers::NONE) => -page(),
            (KeyCode::PageDown, KeyModifiers::NONE) => page(),
            (KeyCode::Up, KeyModifiers::SHIFT) => -1,
            (KeyCode::Down, KeyModifiers::SHIFT) => 1,
            _ => return false,
        };
        self.scroll_transcript(rows);
        true
    }

    pub(super) fn scroll_transcript(&mut self, rows: isize) {
        self.prepare_transcript();
        self.transcript.scroll(history_height(self), rows);
    }
}

#[cfg(test)]
mod tests;
