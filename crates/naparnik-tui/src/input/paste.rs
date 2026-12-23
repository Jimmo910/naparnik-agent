//! Big pastes: more than [`PASTE_LINES`] lines show as one placeholder `[вставка 1, 120 строк]`
//! and are sent in full. A paste arrives as one bracketed paste, or (Windows) as keys typed in a
//! burst: what a burst typed is folded when it ends.

use super::InputState;
use crate::text;

/// A paste of more lines than this is folded.
const PASTE_LINES: usize = 10;

impl InputState {
    /// Folds `start..end`, just pasted, if it is big.
    pub(super) fn fold_if_big(&mut self, start: usize, end: usize) {
        let lines = self.editor.expanded_range(start, end).lines().count();
        if lines <= PASTE_LINES {
            return;
        }
        self.pastes += 1;
        let label = text::paste_label(self.pastes, lines);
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
        let Some((start, length)) = self.burst.take() else {
            return;
        };
        let end = self.editor.cursor();
        let typed = self.editor.text().len().checked_sub(length);
        // Only typing: the text grew by what the cursor went forward.
        if typed.is_some()
            && typed == end.checked_sub(start)
            && self.editor.text().get(start..end).is_some()
        {
            self.fold_if_big(start, end);
            self.refresh_popup();
        }
    }
}
