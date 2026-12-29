//! Pastes. The field remembers what was pasted: the mentions in it (`@...`) are not the user's
//! ([`InputState::take_typed`]). More than [`PASTE_LINES`] lines or [`PASTE_CHARS`] characters show as one
//! placeholder `[вставка 1, 120 строк]` and are sent in full. A paste arrives as one bracketed paste, or
//! (Windows) as keys typed in a burst: what a burst typed is a paste when it ends.

use std::time::Instant;

use naparnik_core::queue::BETWEEN;

use super::complete::{Kind, Popup};
use super::editor::clean;
use super::{Editor, InputState, PasteKind};
use crate::text;

/// A paste of more lines than this is folded.
const PASTE_LINES: usize = 10;
/// So is one of more characters, however few its lines.
const PASTE_CHARS: usize = 2000;
/// A burst of fewer characters is typing: two keys can come as fast. The shortest mention, `@a:b`,
/// has as many.
pub(crate) const MIN_BURST_CHARS: usize = 4;

fn paste_label(pasted: &str, pastes: &mut u32) -> Option<String> {
    let (lines, chars) = (pasted.lines().count(), pasted.chars().count());
    if lines <= PASTE_LINES && chars <= PASTE_CHARS {
        return None;
    }
    *pastes += 1;
    Some(if lines > PASTE_LINES {
        text::paste_label(*pastes, lines)
    } else {
        text::long_paste_label(*pastes, chars)
    })
}

impl InputState {
    pub(crate) fn direct_path(&self) -> bool {
        self.editor.direct_path
    }

    pub(crate) fn mark_path(&mut self) {
        self.editor.direct_path = true;
    }

    pub(crate) fn take_path(&mut self) -> Editor {
        let draft = std::mem::take(&mut self.editor);
        self.clear();
        draft
    }

    /// Only a deliberate return to the field records a choice to keep this exact text.
    pub(crate) fn restore_path(&mut self, mut draft: Editor, chosen_at: Option<Instant>) {
        if draft.paste_in(0..draft.text().len()).is_some() {
            draft.pace.require_confirmation();
        }
        draft.pace.kept_path = chosen_at;
        if self.is_empty() {
            self.editor = draft;
            self.edited();
        } else {
            self.paste(&draft.expanded());
            if draft.pace.came_fast() {
                self.editor.pace.require_confirmation();
            }
        }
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
    /// as pasted. Rebuild labels from the full text, including the draft's pastes.
    pub(crate) fn bring_back(&mut self, messages: &[String]) {
        let mut fields: Vec<Editor> = messages.iter().map(|m| self.history.sent(m)).collect();
        if !self.is_empty() {
            fields.push(self.editor.clone());
        }
        let mut pastes = self.pastes;
        self.change_text(|editor| {
            editor.clear();
            for (at, field) in fields.iter().enumerate() {
                if at > 0 {
                    editor.insert(BETWEEN);
                }
                editor.append(field, |text| paste_label(text, &mut pastes));
            }
        });
        self.pastes = pastes;
    }

    /// `start..end` was just pasted. Folds it if it is big.
    pub(super) fn pasted(&mut self, start: usize, end: usize, kind: PasteKind) {
        self.editor.mark(start, end, kind);
        let pasted = self.editor.expanded_range(start, end);
        if let Some(label) = paste_label(&pasted, &mut self.pastes) {
            self.editor.fold(start, end, &label);
        }
    }

    /// A key is about to be applied; `burst`: it came right after the one before, as the keys of
    /// a paste typed by the terminal do.
    pub(crate) fn burst_key(&mut self, burst: bool) {
        if !burst {
            self.burst_over();
        }
    }

    /// A Tab in text is indentation, even when a popup would take the key.
    pub(crate) fn burst_tab(&mut self) {
        self.insert_separator("\t");
    }

    pub(crate) fn continue_lines(&mut self, count: usize) {
        self.insert_separator(&"\n".repeat(count));
        self.editor.pace.require_confirmation();
    }

    fn insert_separator(&mut self, text: &str) {
        if self.search.is_none() {
            self.insert(text);
            self.preferred_col = None;
            self.refresh_popup();
        }
    }

    /// The same minimum for guarding Enter and for marking mentions. Only inspect the
    /// first few characters: this check also runs after each insertion.
    pub(crate) fn looks_pasted(&self) -> bool {
        let Some((start, length)) = self.burst else {
            return false;
        };
        let end = self.editor.cursor();
        let typed = self.editor.text().len().checked_sub(length);
        // Only typing: the text grew by what the cursor went forward.
        typed.is_some()
            && typed == end.checked_sub(start)
            && self
                .editor
                .text()
                .get(start..end)
                .is_some_and(|s| s.chars().nth(MIN_BURST_CHARS - 1).is_some())
    }

    /// No key follows the last one at once: what was typed since the burst began is one paste.
    pub(crate) fn burst_over(&mut self) {
        let pasted = self.looks_pasted();
        if let Some((start, _)) = self.burst.take()
            && pasted
        {
            self.pasted(start, self.editor.cursor(), PasteKind::Burst);
            self.refresh_popup();
        }
    }
}
