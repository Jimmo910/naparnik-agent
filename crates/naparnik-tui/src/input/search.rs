//! Ctrl+R: search in the sent messages as you type. The field shows the match; Enter leaves it
//! there (nothing is sent), Esc brings back what the field held. Ctrl+R again: an older match.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::editor::Editor;
use super::{InputAction, InputState};

/// A search in progress.
#[derive(Debug)]
pub(super) struct Search {
    /// The field when the search started.
    before: Editor,
    pub(super) query: String,
    /// Index of the entry shown.
    found: Option<usize>,
    /// The last look found nothing; the field still shows the match before it.
    pub(super) failed: bool,
}

impl InputState {
    pub(super) fn start_search(&mut self) {
        self.popup = None;
        self.burst = None;
        self.search = Some(Search {
            before: self.editor.clone(),
            query: String::new(),
            found: None,
            failed: false,
        });
    }

    /// A key while searching.
    pub(super) fn search_key(&mut self, key: KeyEvent) -> InputAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Char(c) if ctrl && !alt => match c.to_ascii_lowercase() {
                'r' => self.look(true),
                'h' => self.shorten_query(),
                'c' | 'g' => self.end_search(false),
                _ => {}
            },
            // Alone, Alt is a shortcut; with Ctrl it is AltGr, a character.
            KeyCode::Char(c) if (ctrl || !alt) && !c.is_control() => {
                self.extend_query(c.encode_utf8(&mut [0; 4]));
            }
            KeyCode::Backspace => self.shorten_query(),
            KeyCode::Enter if key.modifiers.is_empty() => self.end_search(true),
            KeyCode::Esc => self.end_search(false),
            _ => {}
        }
        InputAction::Handled
    }

    /// Adds `text` (typed or pasted; its first line) to the query.
    pub(super) fn extend_query(&mut self, text: &str) {
        let Some(search) = &mut self.search else {
            return;
        };
        let line = text.lines().next().unwrap_or_default();
        search
            .query
            .extend(line.chars().filter(|c| !c.is_control()));
        self.look(false);
    }

    fn shorten_query(&mut self) {
        if let Some(search) = &mut self.search {
            search.query.pop();
        }
        self.look(false);
    }

    /// Shows the newest match; `older`: the next one before the match shown.
    fn look(&mut self, older: bool) {
        let entries = self.history.entries().len();
        let Some(search) = &mut self.search else {
            return;
        };
        if !older && search.query.is_empty() {
            self.editor = search.before.clone();
            search.found = None;
            search.failed = false;
            return;
        }
        let before = search.found.filter(|_| older).unwrap_or(entries);
        let shown = if older {
            self.editor.expanded()
        } else {
            String::new()
        };
        let found = self.history.find(before, &search.query, &shown);
        search.failed = found.is_none();
        if let Some(index) = found {
            search.found = found;
            self.direct_path = false;
            self.pace = Default::default();
            self.editor = self.history.field(index);
        }
    }

    /// Ends the search; `take`: the field keeps the match.
    fn end_search(&mut self, take: bool) {
        let Some(search) = self.search.take() else {
            return;
        };
        if take {
            self.history.reset();
            self.preferred_col = None;
            // A found `/command` must not open a popup that would take the next Up/Down.
            self.dismissed = true;
        } else {
            self.editor = search.before;
        }
    }
}
