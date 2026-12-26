//! Pastes. The field remembers what was pasted: the mentions in it (`@...`) are not the user's
//! ([`InputState::take_typed`]). More than [`PASTE_LINES`] lines or [`PASTE_CHARS`] characters show as one
//! placeholder `[вставка 1, 120 строк]` and are sent in full. A paste arrives as one bracketed paste, or
//! (Windows) as keys typed in a burst: what a burst typed is a paste when it ends.

use naparnik_core::queue::BETWEEN;

use super::complete::{Kind, Popup};
use super::editor::clean;
use super::{Editor, InputState};
use crate::text;

/// A paste of more lines than this is folded.
const PASTE_LINES: usize = 10;
/// So is one of more characters, however few its lines: the field lays out its whole text for every frame.
const PASTE_CHARS: usize = 2000;
/// A burst of fewer characters is typing: two keys can come as fast. The shortest mention, `@a:b`,
/// has as many.
const MIN_BURST_CHARS: usize = 4;

#[derive(Debug)]
pub(super) struct Burst {
    /// Cursor and field length before the first character.
    start: usize,
    length: usize,
    pending_enter: bool,
}

impl InputState {
    /// Start before typing or just after Up recalled a message. In the latter case
    /// Enter can wait for quiet without marking the recalled text as newly pasted.
    pub(crate) fn start_burst(&mut self) {
        self.burst.get_or_insert(Burst {
            start: self.editor.cursor(),
            length: self.editor.text().len(),
            pending_enter: false,
        });
    }

    /// Only a single line of ordinary text can be sent on a fast Enter. An earlier
    /// part of the paste may already be folded, hiding its newlines or command prefix.
    pub(crate) fn hold_enter(&mut self) -> bool {
        let Some(burst) = &mut self.burst else {
            return false;
        };
        let text = self.editor.expanded();
        if text.starts_with('!') || text.trim_start().starts_with('/') || text.contains('\n') {
            return false;
        }
        burst.pending_enter = true;
        true
    }

    pub(crate) fn enter_pending(&self) -> bool {
        self.burst.as_ref().is_some_and(|burst| burst.pending_enter)
    }

    pub(crate) fn take_enter(&mut self) -> bool {
        self.burst
            .as_mut()
            .is_some_and(|burst| std::mem::take(&mut burst.pending_enter))
    }

    /// The words the user typed in the message just sent, without the pasted ones; `None`: nothing
    /// pasted in it could pass for a mention.
    pub(crate) fn take_typed(&mut self) -> Option<String> {
        self.typed.take()
    }

    /// Takes the text back from the external editor; unchanged, the field stays as it was.
    pub fn apply_edit(&mut self, text: &str) {
        if clean(text) != self.editor.expanded() {
            self.change_text(|editor| editor.set_edited(text));
        }
    }

    /// The popup of a mention next to pasted text; `None`: its `@` was pasted, and Enter must not turn
    /// the word into the user's. A paste right behind the cursor is no part of the word to replace.
    pub(super) fn beside_pastes(&self, mut popup: Popup) -> Option<Popup> {
        if popup.kind == Kind::Path {
            if self.editor.is_pasted(popup.range.start) {
                return None;
            }
            if let Some(paste) = self.editor.next_pasted(self.editor.cursor()) {
                popup.range.end = popup.range.end.min(paste);
            }
        }
        Some(popup)
    }

    /// Puts `messages` sent from this field back into it, in front of the draft there is. What was
    /// pasted stays so, and a message the history of this run does not know (`History::sent`) counts
    /// as pasted; a folded paste comes in full: its label stands for nothing in a new text.
    pub(crate) fn bring_back(&mut self, messages: &[String]) {
        let mut fields: Vec<Editor> = messages.iter().map(|m| self.history.sent(m)).collect();
        if !self.is_empty() {
            fields.push(self.editor.clone());
        }
        self.change_text(|editor| {
            editor.clear();
            for (at, field) in fields.iter().enumerate() {
                if at > 0 {
                    editor.insert(BETWEEN);
                }
                editor.append(field);
            }
        });
    }

    /// `start..end` was just pasted. Folds it if it is big.
    pub(super) fn pasted(&mut self, start: usize, end: usize) {
        self.editor.mark_pasted(start, end);
        let pasted = self.editor.expanded_range(start, end);
        let (lines, chars) = (pasted.lines().count(), pasted.chars().count());
        if lines <= PASTE_LINES && chars <= PASTE_CHARS {
            return;
        }
        self.pastes += 1;
        let label = if lines > PASTE_LINES {
            text::paste_label(self.pastes, lines)
        } else {
            text::long_paste_label(self.pastes, chars)
        };
        self.editor.fold(start, end, &label);
    }

    /// A key is about to be applied; `burst`: it came right after the one before, as the keys of
    /// a paste typed by the terminal do.
    pub(crate) fn burst_key(&mut self, burst: bool) {
        if !burst {
            self.burst_over();
        }
    }

    /// No key follows the last one at once: what was typed since the burst began is one paste.
    pub(crate) fn burst_over(&mut self) {
        let Some(Burst { start, length, .. }) = self.burst.take() else {
            return;
        };
        let end = self.editor.cursor();
        let typed = self.editor.text().len().checked_sub(length);
        // Only typing: the text grew by what the cursor went forward.
        if typed.is_some()
            && typed == end.checked_sub(start)
            && let Some(burst) = self.editor.text().get(start..end)
            && burst.chars().count() >= MIN_BURST_CHARS
        {
            self.pasted(start, end);
            self.refresh_popup();
        }
    }
}
