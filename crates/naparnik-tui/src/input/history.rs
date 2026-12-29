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
    /// The fields of this run, each different one once: they know what was pasted, and a big paste is
    /// shown short again.
    fields: Vec<Editor>,
}

/// The typed words of a field, the blanks at the ends aside.
fn typed_words(field: &Editor) -> Option<String> {
    field.typed().map(|typed| typed.trim().to_owned())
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
        let entry = field.expanded();
        let typed = field.typed();
        self.fields
            .retain(|f| f.expanded() != entry || f.typed() != typed);
        let mut sent = field.clone();
        sent.pace = Default::default();
        sent.direct_path = false;
        self.fields.push(sent);
        if self.entries.last() != Some(&entry) {
            self.entries.push(entry);
        }
        self.trim();
    }

    fn trim(&mut self) {
        let extra = self.entries.len().saturating_sub(MAX_ENTRIES);
        self.entries.drain(..extra);
        let extra = self.fields.len().saturating_sub(MAX_ENTRIES);
        self.fields.drain(..extra);
    }

    /// Stops browsing: the field's text is the user's own from now on.
    pub(crate) fn reset(&mut self) {
        self.browsing = None;
        self.draft.clear();
    }

    /// The field showing the entry `index`, the cursor at its end.
    pub(crate) fn field(&self, index: usize) -> Editor {
        self.sent(&self.entries[index])
    }

    /// The field a message was sent from, the cursor at its end. When nothing tells what of it was
    /// typed (no field of this run had this text, or two had it with other words typed), all of it
    /// counts as pasted.
    pub(crate) fn sent(&self, message: &str) -> Editor {
        // A command drops the blanks behind its text; a line break may stand in front (a hidden `!`).
        let text = message.trim();
        let fields = self.fields.iter().rev();
        let mut same = fields.filter(|field| field.expanded().trim() == text);
        match same.next() {
            Some(newest) if same.all(|field| typed_words(field) == typed_words(newest)) => {
                let mut field = newest.clone();
                field.move_to_end();
                field
            }
            _ => Editor::pasted(message),
        }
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

    /// What nobody can tell to be typed counts as pasted.
    #[test]
    fn a_text_is_typed_only_when_the_field_it_came_from_says_so() {
        let mut h = History::default();
        h.set(vec!["old @s:a".into()]);
        let typed = |h: &History, text: &str| h.sent(text).typed();
        let all_pasted = Some("\n".to_owned());
        assert_eq!(typed(&h, "old @s:a"), all_pasted);
        h.push(&Editor::with("see @s:a "));
        assert_eq!(typed(&h, "see @s:a"), None);
        assert_eq!(typed(&h, "\nsee @s:a"), None);
        assert_eq!(typed(&h, "see @s:a\n\nmore"), all_pasted);
        // The same text pasted another time: which one comes back is not known.
        h.push(&Editor::pasted("see @s:a"));
        assert_eq!(typed(&h, "see @s:a"), all_pasted);
        h.push(&Editor::with("see @s:a "));
        assert_eq!(typed(&h, "see @s:a"), all_pasted);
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
