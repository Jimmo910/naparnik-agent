//! History of sent messages, browsed with Up/Down like a shell and searched with Ctrl+R.

use super::editor::Editor;

/// Most messages kept.
const MAX_ENTRIES: usize = 1000;

#[derive(Debug, Default, Clone)]
pub(crate) struct History {
    /// The messages in full.
    entries: Vec<String>,
    /// Index of the entry shown while browsing.
    browsing: Option<usize>,
    /// What the field held when browsing started; Down past the newest entry brings it back.
    draft: Editor,
    /// The fields of this run that held big pastes, to show them short again.
    folded: Vec<Editor>,
}

impl History {
    pub(crate) fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Replaces the entries (oldest first).
    pub(crate) fn set(&mut self, entries: Vec<String>) {
        self.entries = entries;
        self.trim();
        self.reset();
    }

    /// The messages of a resumed session become the newest ones.
    pub(crate) fn resume(&mut self, sent: Vec<String>) {
        self.entries.retain(|entry| !sent.contains(entry));
        self.entries.extend(sent);
        self.trim();
        self.reset();
    }

    /// Adds what the field holds (a repeat of the newest entry is not added again) and stops
    /// browsing.
    pub(crate) fn push(&mut self, field: &Editor) {
        self.reset();
        if field.has_folds() {
            self.folded.push(field.clone());
        }
        let entry = field.expanded();
        if self.entries.last() != Some(&entry) {
            self.entries.push(entry);
            self.trim();
        }
    }

    fn trim(&mut self) {
        let extra = self.entries.len().saturating_sub(MAX_ENTRIES);
        self.entries.drain(..extra);
    }

    /// Stops browsing: the field's text is the user's own from now on.
    pub(crate) fn reset(&mut self) {
        self.browsing = None;
        self.draft.clear();
    }

    /// The field showing the entry `index`, the cursor at its end.
    pub(crate) fn field(&self, index: usize) -> Editor {
        let entry = &self.entries[index];
        let folded = self.folded.iter().rev().find(|e| e.expanded() == *entry);
        let mut field = folded.map_or_else(|| Editor::with(entry), Editor::clone);
        field.move_to_end();
        field
    }

    /// The newest entry before the index `before` that contains `query` (case ignored) and is
    /// not `shown`.
    pub(crate) fn find(&self, before: usize, query: &str, shown: &str) -> Option<usize> {
        let query = query.to_lowercase();
        self.entries[..before.min(self.entries.len())]
            .iter()
            .rposition(|e| e != shown && e.to_lowercase().contains(&query))
    }

    /// Up: the next older entry, or `None` at the oldest. `current` is kept as the draft when
    /// browsing starts.
    pub(crate) fn older(&mut self, current: &Editor) -> Option<Editor> {
        let index = match self.browsing {
            None if self.entries.is_empty() => return None,
            None => {
                self.draft = current.clone();
                self.entries.len() - 1
            }
            Some(0) => return None,
            Some(i) => i - 1,
        };
        self.browsing = Some(index);
        Some(self.field(index))
    }

    /// Down: the next newer entry, the draft after the newest one, `None` when not browsing.
    pub(crate) fn newer(&mut self) -> Option<Editor> {
        let index = self.browsing?;
        if index + 1 < self.entries.len() {
            self.browsing = Some(index + 1);
            Some(self.field(index + 1))
        } else {
            self.browsing = None;
            let mut draft = std::mem::take(&mut self.draft);
            draft.move_to_end();
            Some(draft)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(field: Option<Editor>) -> Option<String> {
        field.map(|f| f.text().to_owned())
    }

    fn older(h: &mut History, current: &str) -> Option<String> {
        text(h.older(&Editor::with(current)))
    }

    #[test]
    fn browse_back_and_forth_and_return_to_the_draft() {
        let mut h = History::default();
        assert_eq!(older(&mut h, "x"), None);
        h.push(&Editor::with("one"));
        h.push(&Editor::with("two"));
        assert_eq!(text(h.newer()), None);
        assert_eq!(older(&mut h, "draft").as_deref(), Some("two"));
        assert_eq!(older(&mut h, "two").as_deref(), Some("one"));
        assert_eq!(older(&mut h, "one"), None);
        assert_eq!(text(h.newer()).as_deref(), Some("two"));
        assert_eq!(text(h.newer()).as_deref(), Some("draft"));
        assert_eq!(text(h.newer()), None);
    }

    #[test]
    fn repeats_are_not_added_and_the_size_is_capped() {
        let mut h = History::default();
        h.push(&Editor::with("a"));
        h.push(&Editor::with("a"));
        assert_eq!(h.entries(), ["a"]);
        h.set((0..MAX_ENTRIES + 5).map(|i| i.to_string()).collect());
        assert_eq!(h.entries().len(), MAX_ENTRIES);
        assert_eq!(h.entries()[0], "5");
    }

    #[test]
    fn a_resumed_session_adds_its_messages_as_the_newest() {
        let mut h = History::default();
        h.set(vec!["a".into(), "b".into(), "c".into()]);
        h.resume(vec!["b".into(), "d".into()]);
        assert_eq!(h.entries(), ["a", "c", "b", "d"]);
    }
}
