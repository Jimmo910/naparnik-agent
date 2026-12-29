//! The input field of the terminal UI: a multi-line editor with history of sent
//! messages. Pure state: keys and pastes go in, [`InputAction`]s come out; nothing here touches
//! the terminal.
//!
//! Keys (only [`KeyEventKind::Press`] events are handled, others give [`InputAction::Ignored`]):
//!
//! | Key | Action |
//! |---|---|
//! | Enter | send ([`InputAction::Submit`]; blank text is not sent) |
//! | Shift+Enter, Alt+Enter, Ctrl+J | new line |
//! | Left/Right, Ctrl+B/F | one grapheme |
//! | Alt+B/F, Ctrl+Left/Right, Alt+Left/Right | one word |
//! | Home/End, Ctrl+A/E | start/end of the line |
//! | Up/Down | row up/down; on the first/last row: older/newer sent message |
//! | Backspace (Ctrl+H), Delete | the grapheme before/after the cursor |
//! | Ctrl+W | back to the previous whitespace |
//! | Alt+Backspace, Ctrl+Backspace / Alt+D | the word before / after the cursor |
//! | Ctrl+U / Ctrl+K | to the start / end of the line (at the edge: the line break) |
//! | Ctrl+D | the grapheme after the cursor; on an empty field it is not handled |
//! | Ctrl+R | search the sent messages ([`search`]) |
//!
//! Everything else (Esc, Ctrl+C, Ctrl+D on an empty field, Tab, Shift+Tab, PageUp, ...) is
//! returned as [`InputAction::Unhandled`]: what it means (interrupt, clear, quit, mode change)
//! is the app's decision, made with [`InputState::is_empty`] and [`InputState::clear`].
//!
//! Completion: while the first word of a field starting with `/` is typed, a popup lists the
//! matching slash commands ([`InputState::set_commands`]); for a word starting with `@` it lists
//! matching project files ([`InputState::set_files`], from [`scan_files`]; a line under them says
//! when the list was cut at [`MAX_FILES`]) and resources of MCP servers. A pasted `@` opens no
//! popup. Matching is by subsequence, ignoring case. While a popup is open: Up/Down (Ctrl+P/N) select, Tab inserts the selection, Enter inserts it too and
//! for a command also sends, Esc closes the popup (until the text is edited again) and is not
//! returned to the app.
//!
//! A paste ([`InputState::paste`]) inserts its text as typed, line breaks included, and never
//! sends. Control characters are dropped from typed and pasted text, `\r\n` becomes `\n`, a tab
//! four spaces. A big paste shows as a placeholder and is sent in full; `@` in a pasted text names
//! nothing ([`paste`]).
//!
//! Drawing: `&InputState` is a ratatui [`Widget`](ratatui::widgets::Widget); give it
//! [`InputState::desired_height`] rows and put the terminal cursor at
//! [`InputState::cursor_position`]. The text wraps by display width (wide characters, Cyrillic)
//! after a two-column prompt; more than ten rows scroll to keep the cursor visible.
//!
//! Shift+Enter is only distinguishable from Enter when the terminal reports modifiers (the app
//! should push crossterm's `KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES` where
//! supported); Ctrl+J works everywhere (raw mode reports `\n` as Ctrl+J).

mod complete;
mod control;
mod editor;
mod files;
mod history;
pub(crate) mod layout;
mod pace;
mod paste;
mod render;
mod search;

use naparnik_core::config::Keymap;
use naparnik_core::server_offers::ResourceHint;
use std::cell::Cell;
use std::fmt;
use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use complete::{Files, Kind, Popup};
pub(crate) use history::History;
use search::Search;

pub(crate) use editor::{Editor, PasteKind, clean};
pub(crate) use pace::Pace;

pub use complete::CommandInfo;
pub use control::normalize as normalize_control;
pub use control::{answer_key, latin_of_russian_key};
pub use files::{FileIndex, MAX_FILES, scan_files};

/// Columns before the text on every row (the prompt on the first one).
pub(crate) const PROMPT_WIDTH: u16 = 2;

/// Takes a sent message and keeps it.
type SinkFn = Box<dyn FnMut(&str) + Send>;

/// Where the sent messages are written (the host's history file).
#[derive(Default)]
struct Sink(Option<SinkFn>);

impl fmt::Debug for Sink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sink")
    }
}

/// What a key did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputAction {
    /// The key was used (the text, the cursor or the history position may have changed).
    Handled,
    /// Enter: the text to send. The field is cleared; private local commands are not recalled.
    Submit(String),
    /// Not a key of the field: the app decides (Esc, Ctrl+C, Ctrl+D on an empty field, Tab,
    /// Shift+Tab, ...). The field did not change.
    Unhandled(KeyEvent),
    /// Not a press (a release or a repeat report): nothing happened.
    Ignored,
}

pub(crate) fn private(text: &str) -> bool {
    use naparnik_core::slash::{Command, parse};
    matches!(parse(text), Some(Command::Find(_) | Command::Files(_)))
}

/// State of the input field.
#[derive(Debug, Default)]
pub struct InputState {
    editor: Editor,
    history: History,
    /// Display column kept across consecutive Up/Down presses.
    preferred_col: Option<usize>,
    /// Width of the field (prompt included) as last rendered or set; 0 = unknown (no wrapping).
    width: Cell<u16>,
    /// The keys the hints name.
    keys: Keymap,
    commands: Vec<CommandInfo>,
    /// Project files for `@` completion.
    files: Files,
    popup: Option<Popup>,
    /// Esc closed the popup; it stays closed until the text is edited.
    dismissed: bool,
    search: Option<Search>,
    /// The cursor and the length of the text where the typing not yet checked for a paste began.
    burst: Option<(usize, usize)>,
    /// Started with a key or a single pasted path in an empty field. History, the editor,
    /// restored messages and model events do not start file inspections.
    pub(crate) direct_path: bool,
    /// Big pastes so far, for their numbers.
    pastes: u32,
    /// [`Self::take_typed`].
    typed: Option<String>,
    sink: Sink,
    history_warnings: Option<std::sync::mpsc::Receiver<&'static str>>,
}

impl InputState {
    /// The keys of the actions (`[keys]`), for the hints.
    pub(crate) fn set_keys(&mut self, keys: Keymap) {
        self.keys = keys;
    }

    pub fn new() -> Self {
        Self::default()
    }

    pub(crate) fn pace(&mut self) -> &mut Pace {
        &mut self.editor.pace
    }

    /// The text in the field, as shown: a big paste is its placeholder.
    pub fn text(&self) -> &str {
        self.editor.text()
    }

    /// The text in the field with the big pastes in full.
    pub fn expanded_text(&self) -> String {
        self.editor.expanded()
    }

    /// Byte offset of the cursor in [`Self::text`].
    pub fn cursor(&self) -> usize {
        self.editor.cursor()
    }

    pub(crate) fn pasted_command(&self) -> Option<PasteKind> {
        let field = self.editor.text();
        let command = field.trim_start();
        let start = field.len() - command.len();
        let end = command.find(char::is_whitespace).unwrap_or(command.len());
        self.editor.paste_in(start..start + end)
    }

    pub(crate) fn command_completion(&self) -> Option<&str> {
        let popup = self.popup.as_ref().filter(|p| p.kind == Kind::Command)?;
        Some(&popup.items.get(popup.selected)?.replacement)
    }

    pub(crate) fn selecting_path(&self) -> bool {
        !self.editor.text().starts_with("/attach ")
            && self
                .popup
                .as_ref()
                .is_some_and(|p| p.kind != Kind::Command && !p.items.is_empty())
    }

    pub fn is_empty(&self) -> bool {
        self.editor.text().is_empty()
    }

    /// Empties the field (e.g. Ctrl+C on an idle app with text); history browsing stops.
    pub fn clear(&mut self) {
        self.direct_path = false;
        self.search = None;
        self.burst = None;
        self.editor.clear();
        self.history.reset();
        self.preferred_col = None;
        self.dismissed = false;
        self.popup = None;
    }

    /// [`Self::clear`] that Up can undo (Ctrl+C): the text goes to the history of this run.
    pub fn discard(&mut self) {
        if !self.editor.text().trim().is_empty() && !private(self.editor.text()) {
            self.history.push(&self.editor);
        }
        self.clear();
    }

    /// Replaces the text (control characters dropped) and puts the cursor at its end.
    pub fn set_text(&mut self, text: &str) {
        self.change_text(|editor| editor.set(text));
    }

    fn change_text(&mut self, change: impl FnOnce(&mut Editor)) {
        self.direct_path = false;
        self.search = None;
        self.burst = None;
        change(&mut self.editor);
        self.preferred_col = None;
        self.edited();
        self.refresh_popup();
    }

    /// Slash commands offered while the first word starting with `/` is typed.
    pub fn set_commands(&mut self, commands: Vec<CommandInfo>) {
        // The same ones: an open list keeps its choice.
        if self.commands != commands {
            self.commands = commands;
            self.refresh_popup();
        }
    }

    /// Project files offered for `@` (relative, `/`-separated; see [`scan_files`]).
    pub fn set_files(&mut self, files: Vec<String>) {
        self.set_file_index(FileIndex::new(files, false));
    }

    /// [`Self::set_files`] with the list as scanned: a cut one is said in the popup.
    pub(crate) fn set_file_index(&mut self, index: FileIndex) {
        self.files.set_index(index);
        self.refresh_popup();
    }

    /// The resources of MCP servers offered for `@` beside the files.
    pub(crate) fn set_resources(&mut self, resources: Vec<ResourceHint>) {
        if self.files.set_resources(resources) {
            self.refresh_popup();
        }
    }

    /// A popup with something to choose or the history search is shown (Enter and Esc go to it).
    pub fn is_popup_open(&self) -> bool {
        self.popup.as_ref().is_some_and(|p| !p.items.is_empty()) || self.search.is_some()
    }

    /// Sent messages, oldest first.
    pub fn history(&self) -> &[String] {
        self.history.entries()
    }

    /// Replaces the history of sent messages (oldest first).
    pub fn set_history(&mut self, entries: Vec<String>) {
        self.history.set(entries);
    }

    /// Adds the messages of a resumed session as the newest ones.
    pub fn resume_history(&mut self, sent: Vec<String>) {
        self.history.resume(sent);
    }

    /// Every message sent from now on is also given to `sink`.
    pub fn set_history_sink(&mut self, sink: Box<dyn FnMut(&str) + Send>) {
        self.sink = Sink(Some(sink));
    }

    pub fn set_history_warnings(&mut self, warnings: std::sync::mpsc::Receiver<&'static str>) {
        self.history_warnings = Some(warnings);
    }

    /// Report a write failure once per session, even if the disk stays full.
    pub(crate) fn history_warning(&mut self) -> Option<&'static str> {
        let warning = self.history_warnings.as_ref()?.try_recv().ok()?;
        self.history_warnings = None;
        Some(warning)
    }

    /// Flush outstanding writes before the final transcript.
    pub fn finish_history(&mut self) -> Option<&'static str> {
        self.sink = Sink::default();
        self.history_warning()
    }

    /// Sets the width of the field area (prompt included) Up/Down use to find wrapped rows.
    /// Rendering sets it too, so the app only needs this before the first frame.
    pub fn set_width(&mut self, width: u16) {
        self.width.set(width);
    }

    /// Width of the text part of the field for an area `width` columns wide; unknown width
    /// means no wrapping.
    fn text_width(width: u16) -> usize {
        if width == 0 {
            usize::MAX
        } else {
            usize::from(width.saturating_sub(PROMPT_WIDTH).max(1))
        }
    }

    /// Inserts pasted text at the cursor. A paste never sends, whatever it contains.
    pub fn paste(&mut self, text: &str) {
        self.editor.pace.break_run();
        self.direct_path = false;
        if self.search.is_some() {
            return self.extend_query(text);
        }
        let start = self.editor.cursor();
        self.editor.insert(text);
        self.burst = None;
        self.pasted(start, self.editor.cursor(), PasteKind::Marked);
        self.edited();
        self.refresh_popup();
    }

    /// Handles a key. See the module docs for the key table.
    pub fn handle_key(&mut self, key: KeyEvent) -> InputAction {
        if key.kind != KeyEventKind::Press {
            return InputAction::Ignored;
        }
        if self.search.is_some() {
            return self.search_key(key);
        }
        if let Some(action) = self.popup_key(key) {
            self.preferred_col = None;
            return action;
        }
        let vertical = matches!(key.code, KeyCode::Up | KeyCode::Down);
        let action = self.dispatch(key);
        if !vertical {
            self.preferred_col = None;
        }
        self.refresh_popup();
        action
    }

    fn refresh_popup(&mut self) {
        self.popup = if self.dismissed || self.search.is_some() {
            None
        } else {
            let (text, cursor) = (self.editor.text(), self.editor.cursor());
            complete::popup(text, cursor, &self.commands, &self.files)
                .and_then(|popup| self.beside_pastes(popup))
        };
    }

    /// Keys of an open popup; `None` passes the key on to the field.
    fn popup_key(&mut self, key: KeyEvent) -> Option<InputAction> {
        let popup = self.popup.as_mut()?;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let count = popup.items.len();
        if count == 0 {
            return None;
        }
        match key.code {
            KeyCode::Up => popup.selected = (popup.selected + count - 1) % count,
            KeyCode::Char('p') if ctrl => popup.selected = (popup.selected + count - 1) % count,
            KeyCode::Down => popup.selected = (popup.selected + 1) % count,
            KeyCode::Char('n') if ctrl => popup.selected = (popup.selected + 1) % count,
            KeyCode::Tab if key.modifiers.is_empty() => return Some(self.accept(false)),
            KeyCode::Enter
                if key.modifiers.is_empty() && self.editor.text().starts_with("/attach ") =>
            {
                return None;
            }
            KeyCode::Enter if key.modifiers.is_empty() => return Some(self.accept(true)),
            KeyCode::Esc => {
                self.popup = None;
                self.dismissed = true;
            }
            _ => return None,
        }
        Some(InputAction::Handled)
    }

    /// Puts the selected item in place of the completed word. A command chosen with Enter is
    /// sent; otherwise a space follows (or the cursor steps over the one already there).
    fn accept(&mut self, enter: bool) -> InputAction {
        let Some(popup) = self.popup.take() else {
            return InputAction::Handled;
        };
        let Some(item) = popup.items.get(popup.selected) else {
            return InputAction::Handled;
        };
        let Range { start, end } = popup.range;
        self.editor.replace(start, end, &item.replacement);
        self.edited();
        if enter && popup.kind == Kind::Command {
            return self.submit();
        }
        if item.unfinished {
            // The rest of an address is typed before the quote that ends it.
            if item.replacement.ends_with('"') {
                self.editor.move_left();
            }
            return InputAction::Handled;
        }
        if self.editor.text()[self.editor.cursor()..].starts_with(char::is_whitespace) {
            self.editor.move_right();
        } else {
            self.editor.insert(" ");
        }
        self.refresh_popup();
        InputAction::Handled
    }

    fn dispatch(&mut self, key: KeyEvent) -> InputAction {
        let mods = key.modifiers;
        let ctrl = mods.contains(KeyModifiers::CONTROL);
        let alt = mods.contains(KeyModifiers::ALT);
        let shift = mods.contains(KeyModifiers::SHIFT);
        let e = &mut self.editor;
        match key.code {
            KeyCode::Enter if shift || alt || ctrl => self.insert("\n"),
            KeyCode::Enter => return self.submit(),
            // AltGr arrives as Ctrl+Alt on Windows: a printable character, not a shortcut.
            KeyCode::Char(c) if ctrl && alt => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
                'j' => self.insert("\n"),
                'a' => e.move_line_start(),
                'e' => e.move_line_end(),
                'b' => e.move_left(),
                'f' => e.move_right(),
                'h' => self.edit(Editor::delete_back),
                'w' => self.edit(Editor::delete_space_word_back),
                'u' => self.edit(Editor::kill_to_line_start),
                'k' => self.edit(Editor::kill_to_line_end),
                'd' if !e.text().is_empty() => self.edit(Editor::delete_forward),
                'r' => self.start_search(),
                _ => return InputAction::Unhandled(key),
            },
            KeyCode::Char(c) if alt => match c.to_ascii_lowercase() {
                'b' => e.move_word_left(),
                'f' => e.move_word_right(),
                'd' => self.edit(Editor::delete_word_forward),
                _ => return InputAction::Unhandled(key),
            },
            // A control character the terminal left raw is never text ([`normalize_control`]).
            KeyCode::Char(c) if c.is_control() => return InputAction::Ignored,
            KeyCode::Char(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace if ctrl || alt => self.edit(Editor::delete_word_back),
            KeyCode::Backspace => self.edit(Editor::delete_back),
            KeyCode::Delete => self.edit(Editor::delete_forward),
            KeyCode::Left if ctrl || alt => e.move_word_left(),
            KeyCode::Right if ctrl || alt => e.move_word_right(),
            KeyCode::Left => e.move_left(),
            KeyCode::Right => e.move_right(),
            KeyCode::Home => e.move_line_start(),
            KeyCode::End => e.move_line_end(),
            KeyCode::Up => self.vertical(true),
            KeyCode::Down => self.vertical(false),
            _ => return InputAction::Unhandled(key),
        }
        InputAction::Handled
    }

    fn insert(&mut self, text: &str) {
        if self.is_empty() {
            self.direct_path = true;
            self.editor.pace = Pace::default();
        }
        self.burst
            .get_or_insert((self.editor.cursor(), self.editor.text().len()));
        self.editor.insert(text);
        self.edited();
    }

    fn edit(&mut self, op: fn(&mut Editor)) {
        op(&mut self.editor);
        self.edited();
    }

    /// The text changed by the user: it is no longer a history entry being browsed.
    fn edited(&mut self) {
        self.history.reset();
        self.dismissed = false;
    }

    pub(crate) fn submit(&mut self) -> InputAction {
        if self.editor.text().trim().is_empty() {
            return InputAction::Handled;
        }
        let mut text = self.editor.expanded();
        // A `!` hidden behind a placeholder was not typed: it must not run as a command.
        if text.starts_with('!') && !self.editor.text().starts_with('!') {
            text.insert(0, '\n');
        }
        if !private(&text) {
            self.history.push(&self.editor);
            if let Some(sink) = &mut self.sink.0 {
                sink(&text);
            }
        }
        self.typed = self.editor.typed();
        self.clear();
        InputAction::Submit(text)
    }

    /// Up/Down: the row above/below at the same column; past the first/last row, the
    /// older/newer history entry.
    fn vertical(&mut self, up: bool) {
        let text = self.editor.text();
        let rows = self.editor.rows(Self::text_width(self.width.get()));
        let (row, col) = layout::locate(text, &rows, self.editor.cursor());
        let col = *self.preferred_col.get_or_insert(col);
        let target = if up {
            row.checked_sub(1)
        } else {
            Some(row + 1).filter(|&r| r < rows.len())
        };
        if let Some(target) = target {
            let pos = layout::offset_at(text, &rows, target, col);
            drop(rows);
            self.editor.set_cursor(pos);
            return;
        }
        drop(rows);
        let recalled = if up {
            self.history.older(&self.editor)
        } else {
            self.history.newer()
        };
        if let Some(field) = recalled {
            self.direct_path = false;
            self.editor = field;
            self.burst = None;
            self.preferred_col = None;
            // A recalled `/command` must not open a popup that would take the next Up/Down.
            self.dismissed = true;
        }
    }
}

#[cfg(test)]
mod field_tests;

#[cfg(test)]
mod tests {
    use ratatui::buffer::Buffer;
    use ratatui::layout::{Position, Rect};
    use ratatui::style::Modifier;
    use ratatui::widgets::Widget;

    use super::*;

    pub(super) fn press(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    pub(super) fn key(code: KeyCode) -> KeyEvent {
        press(code, KeyModifiers::NONE)
    }

    pub(super) fn ctrl(c: char) -> KeyEvent {
        press(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    pub(super) fn alt(c: char) -> KeyEvent {
        press(KeyCode::Char(c), KeyModifiers::ALT)
    }

    pub(super) fn typed(state: &mut InputState, text: &str) {
        for c in text.chars() {
            assert_eq!(
                state.handle_key(key(KeyCode::Char(c))),
                InputAction::Handled
            );
        }
    }

    /// The text with `|` at the cursor.
    pub(super) fn shown(state: &InputState) -> String {
        let mut s = state.text().to_string();
        s.insert(state.cursor(), '|');
        s
    }

    #[test]
    fn typing_inserts_characters_and_shift_keeps_them() {
        let mut s = InputState::new();
        typed(&mut s, "Привет");
        s.handle_key(press(KeyCode::Char('!'), KeyModifiers::SHIFT));
        assert_eq!(shown(&s), "Привет!|");
        // AltGr (Ctrl+Alt on Windows) types a character.
        s.handle_key(press(
            KeyCode::Char('@'),
            KeyModifiers::CONTROL | KeyModifiers::ALT,
        ));
        assert_eq!(shown(&s), "Привет!@|");
    }

    #[test]
    fn only_press_events_are_handled() {
        let mut s = InputState::new();
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            let ev = KeyEvent::new_with_kind(KeyCode::Char('a'), KeyModifiers::NONE, kind);
            assert_eq!(s.handle_key(ev), InputAction::Ignored);
            let enter = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, kind);
            s.set_text("x");
            assert_eq!(s.handle_key(enter), InputAction::Ignored);
            assert_eq!(s.text(), "x");
            s.clear();
        }
        assert_eq!(s.text(), "");
    }

    #[test]
    fn enter_submits_clears_and_skips_blank_text() {
        let mut s = InputState::new();
        assert_eq!(s.handle_key(key(KeyCode::Enter)), InputAction::Handled);
        typed(&mut s, "  ");
        assert_eq!(s.handle_key(key(KeyCode::Enter)), InputAction::Handled);
        assert_eq!(s.text(), "  ");
        s.clear();
        typed(&mut s, "hi");
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            InputAction::Submit("hi".into())
        );
        assert!(s.is_empty());
        assert_eq!(s.history(), ["hi"]);
    }

    #[test]
    fn shift_enter_alt_enter_and_ctrl_j_insert_a_new_line() {
        let mut s = InputState::new();
        typed(&mut s, "a");
        s.handle_key(press(KeyCode::Enter, KeyModifiers::SHIFT));
        typed(&mut s, "b");
        s.handle_key(press(KeyCode::Enter, KeyModifiers::ALT));
        typed(&mut s, "c");
        s.handle_key(ctrl('j'));
        typed(&mut s, "d");
        assert_eq!(shown(&s), "a\nb\nc\nd|");
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            InputAction::Submit("a\nb\nc\nd".into())
        );
    }

    #[test]
    fn paste_inserts_line_breaks_and_never_submits() {
        let mut s = InputState::new();
        typed(&mut s, "[]");
        s.handle_key(key(KeyCode::Left));
        s.paste("one\r\ntwo\n\nthree\n\u{1b}[31m");
        assert_eq!(shown(&s), "[one\ntwo\n\nthree\n[31m|]");
        assert!(s.history().is_empty());
    }

    #[test]
    fn app_level_keys_are_returned_unhandled_and_change_nothing() {
        let mut s = InputState::new();
        for k in [
            key(KeyCode::Esc),
            ctrl('c'),
            ctrl('d'),
            key(KeyCode::Tab),
            key(KeyCode::BackTab),
            press(KeyCode::BackTab, KeyModifiers::SHIFT),
            key(KeyCode::PageUp),
            alt('x'),
        ] {
            assert_eq!(s.handle_key(k), InputAction::Unhandled(k));
        }
        typed(&mut s, "ab");
        s.handle_key(key(KeyCode::Home));
        for k in [key(KeyCode::Esc), ctrl('c')] {
            assert_eq!(s.handle_key(k), InputAction::Unhandled(k));
        }
        assert_eq!(shown(&s), "|ab");
        // Ctrl+D with text deletes forward.
        assert_eq!(s.handle_key(ctrl('d')), InputAction::Handled);
        assert_eq!(shown(&s), "|b");
    }

    #[test]
    fn movement_keys() {
        let mut s = InputState::new();
        s.set_text("one two\nthree four");
        let steps: [(KeyEvent, &str); 12] = [
            (ctrl('a'), "one two\n|three four"),
            (ctrl('e'), "one two\nthree four|"),
            (key(KeyCode::Home), "one two\n|three four"),
            (key(KeyCode::End), "one two\nthree four|"),
            (alt('b'), "one two\nthree |four"),
            (
                press(KeyCode::Left, KeyModifiers::CONTROL),
                "one two\n|three four",
            ),
            (
                press(KeyCode::Left, KeyModifiers::ALT),
                "one |two\nthree four",
            ),
            (alt('f'), "one two|\nthree four"),
            (
                press(KeyCode::Right, KeyModifiers::CONTROL),
                "one two\nthree| four",
            ),
            (key(KeyCode::Left), "one two\nthre|e four"),
            (ctrl('b'), "one two\nthr|ee four"),
            (ctrl('f'), "one two\nthre|e four"),
        ];
        for (k, want) in steps {
            assert_eq!(s.handle_key(k), InputAction::Handled, "{k:?}");
            assert_eq!(shown(&s), want, "{k:?}");
        }
        s.handle_key(key(KeyCode::Right));
        assert_eq!(shown(&s), "one two\nthree| four");
    }

    #[test]
    fn deletion_keys() {
        let mut s = InputState::new();
        s.set_text("git commit -m a/b");
        let steps: [(KeyEvent, &str); 7] = [
            (ctrl('w'), "git commit -m |"),
            (key(KeyCode::Backspace), "git commit -m|"),
            (ctrl('h'), "git commit -|"),
            (press(KeyCode::Backspace, KeyModifiers::ALT), "git |"),
            (ctrl('a'), "|git "),
            (alt('d'), "| "),
            (key(KeyCode::Delete), "|"),
        ];
        for (k, want) in steps {
            s.handle_key(k);
            assert_eq!(shown(&s), want, "{k:?}");
        }
        s.set_text("ab cd ef");
        s.handle_key(press(KeyCode::Backspace, KeyModifiers::CONTROL));
        assert_eq!(shown(&s), "ab cd |");
        s.set_text("one\ntwo three");
        s.handle_key(alt('b'));
        s.handle_key(ctrl('u'));
        assert_eq!(shown(&s), "one\n|three");
        s.handle_key(ctrl('u'));
        assert_eq!(shown(&s), "one|three");
        s.handle_key(ctrl('k'));
        assert_eq!(shown(&s), "one|");
    }

    #[test]
    fn up_down_move_between_lines_keeping_the_column() {
        let mut s = InputState::new();
        s.set_text("long line\nab\nanother");
        s.handle_key(alt('b'));
        s.handle_key(key(KeyCode::Right));
        s.handle_key(key(KeyCode::Right));
        assert_eq!(shown(&s), "long line\nab\nan|other");
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "long line\nab|\nanother");
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "lo|ng line\nab\nanother");
        s.handle_key(key(KeyCode::Down));
        s.handle_key(key(KeyCode::Down));
        assert_eq!(shown(&s), "long line\nab\nan|other");
        // The column survives a short line in between.
        s.handle_key(key(KeyCode::End));
        s.handle_key(key(KeyCode::Up));
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "long li|ne\nab\nanother");
    }

    #[test]
    fn up_down_follow_wrapped_rows_at_the_rendered_width() {
        let mut s = InputState::new();
        s.set_width(5 + PROMPT_WIDTH);
        s.set_text("abcdefghij");
        // Rows "abcde", "fghij", "" (the cursor row after a full row).
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "abcde|fghij");
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "|abcdefghij");
    }

    #[test]
    fn history_on_first_and_last_row() {
        let mut s = InputState::new();
        for msg in ["first", "multi\nline"] {
            s.set_text(msg);
            s.handle_key(key(KeyCode::Enter));
        }
        typed(&mut s, "draft");
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "multi\nline|");
        // Up inside a multi-line entry moves to its first line before going further back.
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "mult|i\nline");
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "first|");
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "first|");
        s.handle_key(key(KeyCode::Down));
        assert_eq!(shown(&s), "multi\nline|");
        s.handle_key(key(KeyCode::Down));
        assert_eq!(shown(&s), "draft|");
        s.handle_key(key(KeyCode::Down));
        assert_eq!(shown(&s), "draft|");
    }

    #[test]
    fn editing_a_recalled_entry_stops_browsing() {
        let mut s = InputState::new();
        s.set_history(vec!["old".into(), "new".into()]);
        s.handle_key(key(KeyCode::Up));
        typed(&mut s, "!");
        // Down no longer walks the history: the edited text is the user's own.
        s.handle_key(key(KeyCode::Down));
        assert_eq!(shown(&s), "new!|");
        // Up starts browsing again from the newest entry, keeping the edit as the draft.
        s.handle_key(key(KeyCode::Up));
        assert_eq!(shown(&s), "new|");
        s.handle_key(key(KeyCode::Down));
        assert_eq!(shown(&s), "new!|");
    }

    fn with_completions() -> InputState {
        let mut s = InputState::new();
        s.set_commands(vec![
            CommandInfo::new("help", "Справка по командам"),
            CommandInfo::new(
                "compact",
                "Сжать контекст разговора, чтобы освободить место",
            ),
            CommandInfo::new("mode", "Режим разрешений"),
            CommandInfo::new("quit", "Выход"),
        ]);
        s.set_files(
            ["src/main.rs", "src/lib.rs", "docs/my notes.md"]
                .map(String::from)
                .to_vec(),
        );
        s
    }

    #[test]
    fn slash_popup_selects_with_up_down_and_completes_with_tab() {
        let mut s = with_completions();
        typed(&mut s, "/m");
        assert!(s.is_popup_open());
        s.handle_key(key(KeyCode::Down));
        s.handle_key(key(KeyCode::Down));
        // Two items: Down twice wraps back to the first; Up wraps to the last.
        s.handle_key(key(KeyCode::Up));
        assert_eq!(s.handle_key(key(KeyCode::Tab)), InputAction::Handled);
        assert_eq!(shown(&s), "/compact |");
        assert!(!s.is_popup_open());
        assert!(s.history().is_empty());
    }

    #[test]
    fn enter_on_the_slash_popup_sends_the_selected_command() {
        let mut s = with_completions();
        typed(&mut s, "/he");
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            InputAction::Submit("/help".into())
        );
        assert!(s.is_empty());
        assert!(!s.is_popup_open());
        // Arguments after the first word are kept.
        s.set_text("/mo plan");
        s.handle_key(key(KeyCode::Home));
        s.handle_key(key(KeyCode::Right));
        s.handle_key(key(KeyCode::Right));
        assert!(s.is_popup_open());
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            InputAction::Submit("/mode plan".into())
        );
    }

    #[test]
    fn esc_closes_the_popup_until_the_text_changes() {
        let mut s = with_completions();
        typed(&mut s, "/");
        assert_eq!(s.handle_key(key(KeyCode::Esc)), InputAction::Handled);
        assert!(!s.is_popup_open());
        let esc = key(KeyCode::Esc);
        assert_eq!(s.handle_key(esc), InputAction::Unhandled(esc));
        // Closed: Enter sends the text as typed.
        s.handle_key(key(KeyCode::Left));
        s.handle_key(key(KeyCode::Right));
        assert!(!s.is_popup_open());
        typed(&mut s, "q");
        assert!(s.is_popup_open());
        // A popup that matches nothing is not shown.
        typed(&mut s, "zz");
        assert!(!s.is_popup_open());
    }

    #[test]
    fn at_popup_completes_paths_and_enter_does_not_send() {
        let mut s = with_completions();
        typed(&mut s, "see @smr");
        assert!(s.is_popup_open());
        assert_eq!(s.handle_key(key(KeyCode::Tab)), InputAction::Handled);
        assert_eq!(shown(&s), "see @src/main.rs |");
        typed(&mut s, "and @notes");
        assert_eq!(s.handle_key(key(KeyCode::Enter)), InputAction::Handled);
        assert_eq!(shown(&s), "see @src/main.rs and @\"docs/my notes.md\" |");
        // In the middle of the text the space already there is reused.
        s.set_text("@lib tail");
        s.handle_key(key(KeyCode::Home));
        s.handle_key(key(KeyCode::Right));
        s.handle_key(key(KeyCode::Right));
        s.handle_key(key(KeyCode::Tab));
        assert_eq!(shown(&s), "@src/lib.rs |tail");
        // A pasted `@` opens no popup, one typed behind it does.
        s.clear();
        s.paste("@main");
        assert!(!s.is_popup_open());
        typed(&mut s, " @main");
        assert!(s.is_popup_open());
    }

    #[test]
    fn a_recalled_command_does_not_open_the_popup() {
        let mut s = with_completions();
        s.set_history(vec!["/quit".into(), "/help".into()]);
        s.handle_key(key(KeyCode::Up));
        assert_eq!(s.text(), "/help");
        assert!(!s.is_popup_open());
        s.handle_key(key(KeyCode::Up));
        assert_eq!(s.text(), "/quit");
    }

    #[test]
    fn popup_renders_below_the_field_at_80_and_40_columns() {
        let mut s = with_completions();
        typed(&mut s, "/");
        s.handle_key(key(KeyCode::Down));
        assert_eq!(s.desired_height(80), 5);
        let (lines, cursor) = render::tests::draw(&s, 80, None);
        assert_eq!(
            lines,
            [
                "› /",
                "  /help     Справка по командам",
                "  /compact  Сжать контекст разговора, чтобы освободить место",
                "  /mode     Режим разрешений",
                "  /quit     Выход",
            ]
        );
        assert_eq!(cursor, Position { x: 3, y: 0 });
        let (lines, _) = render::tests::draw(&s, 40, None);
        assert_eq!(lines[2], "  /compact  Сжать контекст разговора, чт");
        // The selected row is reversed, the description dim; the others are not reversed.
        let area = Rect::new(0, 0, 40, 5);
        let mut buf = Buffer::empty(area);
        (&s).render(area, &mut buf);
        assert!(buf[(2, 2)].modifier.contains(Modifier::REVERSED));
        assert!(buf[(12, 2)].modifier.contains(Modifier::DIM));
        assert!(!buf[(2, 1)].modifier.contains(Modifier::REVERSED));
        // Too little room: the field keeps its row, the popup shows the selection.
        let (lines, _) = render::tests::draw(&s, 40, Some(2));
        assert_eq!(lines, ["› /", "  /compact  Сжать контекст разговора, чт"]);
    }

    #[test]
    fn a_cut_file_list_is_said_under_the_popup() {
        let mut s = InputState::new();
        s.set_file_index(FileIndex::new(vec!["a.rs".into(), "b.rs".into()], true));
        typed(&mut s, "@rs");
        assert!(s.is_popup_open());
        assert_eq!(s.desired_height(60), 4);
        let note = "  Список файлов обрезан: @ видит не все";
        let (lines, _) = render::tests::draw(&s, 60, None);
        assert_eq!(lines, ["› @rs", "  a.rs", "  b.rs", note]);
        let area = Rect::new(0, 0, 60, 4);
        let mut buf = Buffer::empty(area);
        (&s).render(area, &mut buf);
        assert!(buf[(2, 3)].modifier.contains(Modifier::DIM));
        // One row below the field: the selected file, not the note.
        let (lines, _) = render::tests::draw(&s, 60, Some(2));
        assert_eq!(lines, ["› @rs", "  a.rs"]);
        // Nothing matches: the note alone, and Enter sends the text as typed.
        typed(&mut s, "zz");
        assert!(!s.is_popup_open());
        let (lines, _) = render::tests::draw(&s, 60, None);
        assert_eq!(lines, ["› @rszz", note]);
        assert_eq!(
            s.handle_key(key(KeyCode::Enter)),
            InputAction::Submit("@rszz".into())
        );
        // A whole list: no note.
        s.set_files(vec!["a.rs".into()]);
        typed(&mut s, "@a");
        assert_eq!(s.desired_height(60), 2);
    }

    #[test]
    fn popup_labels_are_escaped() {
        let mut s = InputState::new();
        s.set_files(vec!["bad\u{1b}[2Jname.txt".into()]);
        typed(&mut s, "@bad");
        let (lines, _) = render::tests::draw(&s, 40, None);
        assert_eq!(lines[1], "  bad\\x1b[2Jname.txt");
    }
}
