//! The text being edited and its cursor: grapheme-aware editing operations, no keys and no
//! screen geometry (those are in the parent module and in [`super::layout`]).
//!
//! A part of the text may be a placeholder for something longer (a big paste): it is one unit -
//! the cursor never stops inside it, deleting any of it deletes all of it - and
//! [`Editor::expanded`] gives the text with what it stands for.
//!
//! The editor knows which parts of the text were pasted ([`Editor::mark_pasted`]), whatever is typed
//! around, into or over them; [`Editor::typed`] gives the rest.

use std::collections::HashSet;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::layout::{Cache, Row};

/// Spaces a tab is replaced with (a tab has no fixed width in a terminal cell grid).
const TAB_SPACES: &str = "    ";

/// A placeholder in the text: where it is and what it stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Fold {
    start: usize,
    end: usize,
    content: String,
}

/// Only a run of ordinary key events can also be fast typing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PasteKind {
    Marked,
    Burst,
}

/// Text of the field and the cursor position.
#[derive(Debug, Default, Clone)]
pub(crate) struct Editor {
    text: String,
    /// The pace belongs to the draft, including while a question or history hides it.
    pub(crate) pace: super::Pace,
    /// Started with a key or the paste of a path in an empty field.
    pub(super) direct_path: bool,
    cache: Cache,
    /// Byte offset of the cursor, always on a grapheme boundary and outside the placeholders.
    cursor: usize,
    /// In the order of the text.
    folds: Vec<Fold>,
    /// The pasted parts, the placeholders among them, in the order of the text; they do not overlap.
    pasted: Vec<(Range<usize>, PasteKind)>,
}

/// The last word of `text` begins a mention: `@`, also in brackets.
fn ends_in_mention(text: &str) -> bool {
    let word = text.rsplit(char::is_whitespace).next().unwrap_or_default();
    word.trim_start_matches(['(', '[']).starts_with('@')
}

/// The parts of `line` that hold one of the `pasted` lines whole, in order; those that overlap are
/// one part. A pasted line without `@` names nothing and is looked for only as the whole `line`.
fn pasted_in(line: &str, pasted: &HashSet<&str>) -> Vec<Range<usize>> {
    let whole = line.trim();
    if pasted.contains(whole) {
        let start = line.len() - line.trim_start().len();
        return std::iter::once(start..start + whole.len()).collect();
    }
    if !line.contains('@') {
        return Vec::new();
    }
    let mut found: Vec<Range<usize>> = Vec::new();
    for part in pasted.iter().filter(|part| part.contains('@')) {
        let places = line.match_indices(*part);
        found.extend(places.map(|(at, _)| at..at + part.len()));
    }
    found.sort_by_key(|part| part.start);
    let mut parts: Vec<Range<usize>> = Vec::with_capacity(found.len());
    for part in found {
        match parts.last_mut() {
            Some(last) if part.start <= last.end => last.end = last.end.max(part.end),
            _ => parts.push(part),
        }
    }
    parts
}

/// Text as the field keeps it: line breaks are `\n` (`\r\n` and a lone `\r` become `\n`), a tab
/// becomes four spaces, other control characters (ESC, BEL, ...) are dropped so pasted bytes can
/// never drive the terminal.
pub(crate) fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\n' => out.push('\n'),
            '\t' => out.push_str(TAB_SPACES),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Letters, digits and `_` make words for Alt+B/F, Ctrl+Left/Right and Alt+Backspace.
fn is_word(grapheme: &str) -> bool {
    grapheme
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn is_space(grapheme: &str) -> bool {
    grapheme.chars().all(char::is_whitespace)
}

impl Editor {
    /// The field with `text` (cleaned) and the cursor at its end.
    pub(crate) fn with(text: &str) -> Self {
        let mut editor = Self::default();
        editor.set(text);
        editor
    }

    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub(crate) fn at_end(&self) -> bool {
        self.cursor == self.text.len()
    }

    pub(super) fn rows(&self, width: usize) -> std::cell::Ref<'_, [Row]> {
        self.cache.get(&self.text, width)
    }

    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    /// Replaces the text (cleaned) and puts the cursor at its end.
    pub(crate) fn set(&mut self, text: &str) {
        self.clear();
        self.text = clean(text);
        self.cursor = self.text.len();
    }

    /// [`Self::with`] a text of which nobody can tell what was typed.
    pub(crate) fn pasted(text: &str) -> Self {
        let mut editor = Self::with(text);
        editor.mark_pasted(0, editor.text.len());
        editor
    }

    /// [`Self::set`] with the text as another program changed it: the pasted lines still in it stay
    /// pasted, wherever they are now; the blanks at their ends do not count.
    pub(crate) fn set_edited(&mut self, text: &str) {
        let texts = self.pasted_texts();
        let lines = texts.iter().flat_map(|text| text.lines());
        let lines: HashSet<&str> = lines.map(str::trim).filter(|l| !l.is_empty()).collect();
        self.set(text);
        let mut found = Vec::new();
        let mut at = 0;
        for line in self.text.split('\n') {
            let parts = pasted_in(line, &lines).into_iter();
            found.extend(parts.map(|part| at + part.start..at + part.end));
            at += line.len() + 1;
        }
        self.pasted = found.into_iter().map(|r| (r, PasteKind::Marked)).collect();
    }

    /// Append the original text, giving each large pasted part a fresh placeholder.
    pub(super) fn append(&mut self, other: &Self, mut label: impl FnMut(&str) -> Option<String>) {
        if other.pace.came_fast() {
            self.pace.require_confirmation();
        }
        self.move_to_end();
        let mut from = 0;
        for ((range, kind), text) in other.pasted.iter().zip(other.pasted_texts()) {
            self.insert(&other.text[from..range.start]);
            let start = self.cursor;
            self.insert(&text);
            if let Some(label) = label(&text) {
                self.fold(start, self.cursor, &label);
            } else {
                self.mark(start, self.cursor, *kind);
            }
            from = range.end;
        }
        self.insert(&other.text[from..]);
    }

    pub(crate) fn clear(&mut self) {
        self.pace = Default::default();
        self.direct_path = false;
        self.cache.invalidate();
        self.pasted.clear();
        self.folds.clear();
        self.text.clear();
        self.cursor = 0;
    }

    /// Moves the cursor to `pos`, or to the grapheme boundary before it. Inside a placeholder it
    /// goes on to the side it was moving to, so that Down gets past a wrapped one.
    pub(crate) fn set_cursor(&mut self, pos: usize) {
        if pos >= self.text.len() {
            self.cursor = self.text.len();
            return;
        }
        let boundary = self
            .text
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|&i| i <= pos)
            .last()
            .unwrap_or(0);
        self.cursor = self.outside(boundary, boundary > self.cursor);
    }

    pub(crate) fn move_to_end(&mut self) {
        self.cursor = self.text.len();
    }

    /// Inserts `text` (cleaned) at the cursor and moves the cursor after it.
    pub(crate) fn insert(&mut self, text: &str) {
        self.splice(self.cursor, self.cursor, &clean(text));
    }

    /// A single key in the line dialogue. Keep a typed tab as one character.
    pub(crate) fn push(&mut self, c: char) {
        if !c.is_control() || matches!(c, '\t' | '\n') {
            self.splice(self.cursor, self.cursor, c.encode_utf8(&mut [0; 4]));
        }
    }

    /// Replaces `start..end` (cleaned) and puts the cursor after the new text.
    pub(crate) fn replace(&mut self, start: usize, end: usize, with: &str) {
        self.splice(start, end, &clean(with));
    }

    fn delete(&mut self, start: usize, end: usize) {
        if start < end {
            self.splice(start, end, "");
        } else {
            self.cursor = start;
        }
    }

    /// Every change of the text goes through here: a placeholder touched at all goes as a
    /// whole, the ones after the change move with it. Of a pasted part what is left stays pasted;
    /// `with` is not.
    fn splice(&mut self, mut start: usize, mut end: usize, with: &str) {
        self.pace.kept_path = None;
        if start < end {
            self.pace.clear_tail();
        }
        self.cache.invalidate();
        for fold in &self.folds {
            if fold.start < end && fold.end > start {
                start = start.min(fold.start);
                end = end.max(fold.end);
            }
        }
        self.folds.retain(|f| f.end <= start || f.start >= end);
        for fold in self.folds.iter_mut().filter(|f| f.start >= end) {
            fold.start = fold.start - (end - start) + with.len();
            fold.end = fold.end - (end - start) + with.len();
        }
        let moved = |at: usize| at - (end - start) + with.len();
        let mut pasted = Vec::with_capacity(self.pasted.len() + 1);
        for (part, kind) in self.pasted.drain(..) {
            if part.start < start {
                pasted.push((part.start..part.end.min(start), kind));
            }
            if part.end > end {
                pasted.push((moved(part.start.max(end))..moved(part.end), kind));
            }
        }
        self.pasted = pasted;
        self.text.replace_range(start..end, with);
        self.cursor = start + with.len();
    }

    /// `start..end`, just inserted, was pasted.
    pub(crate) fn mark_pasted(&mut self, start: usize, end: usize) {
        self.mark(start, end, PasteKind::Marked);
    }

    pub(super) fn mark(&mut self, start: usize, end: usize, kind: PasteKind) {
        if start < end {
            let at = self.pasted.partition_point(|(p, _)| p.start < start);
            self.pasted.insert(at, (start..end, kind));
        }
    }

    pub(super) fn paste_in(&self, word: Range<usize>) -> Option<PasteKind> {
        let mut found = None;
        for (part, kind) in &self.pasted {
            if part.start < word.end && part.end > word.start {
                if *kind == PasteKind::Marked {
                    return Some(*kind);
                }
                found = Some(*kind);
            }
        }
        found
    }

    /// The character at `at` was pasted.
    pub(crate) fn is_pasted(&self, at: usize) -> bool {
        self.pasted.iter().any(|(part, _)| part.contains(&at))
    }

    /// Where the first pasted part that begins at `at` or behind it does.
    pub(crate) fn next_pasted(&self, at: usize) -> Option<usize> {
        let mut starts = self.pasted.iter().map(|(part, _)| part.start);
        starts.find(|start| *start >= at)
    }

    /// The pasted parts in full.
    fn pasted_texts(&self) -> Vec<String> {
        let parts = self.pasted.iter();
        parts
            .map(|(p, _)| self.expanded_range(p.start, p.end))
            .collect()
    }

    /// What the user typed, a line break in the place of each pasted part. `None`: no pasted part
    /// could pass for a mention (`@...`). A mention whose `@` was typed is one word with what was
    /// pasted right behind it: the rest of an address.
    pub(crate) fn typed(&self) -> Option<String> {
        let texts = self.pasted_texts();
        if !texts.iter().any(|text| text.contains('@')) {
            return None;
        }
        let mut out = String::new();
        let mut from = 0;
        for ((range, _), text) in self.pasted.iter().zip(&texts) {
            out.push_str(&self.text[from..range.start]);
            from = range.end;
            let of_mention = if ends_in_mention(&out) {
                text.split(char::is_whitespace).next().unwrap_or_default()
            } else {
                ""
            };
            out.push_str(of_mention);
            if of_mention.len() < text.len() {
                out.push('\n');
            }
        }
        out.push_str(&self.text[from..]);
        Some(out)
    }

    /// Puts `label` in the place of `start..end`, a paste, which it stands for from now on.
    pub(crate) fn fold(&mut self, start: usize, end: usize, label: &str) {
        let content = self.expanded_range(start, end);
        self.splice(start, end, label);
        self.mark_pasted(start, start + label.len());
        let fold = Fold {
            start,
            end: start + label.len(),
            content,
        };
        let at = self.folds.partition_point(|f| f.start < start);
        self.folds.insert(at, fold);
    }

    #[cfg(test)]
    fn has_folds(&self) -> bool {
        !self.folds.is_empty()
    }

    /// The text with what the placeholders stand for.
    pub(crate) fn expanded(&self) -> String {
        self.expanded_range(0, self.text.len())
    }

    /// [`Self::expanded`] of `start..end` (no placeholder may cross its ends).
    pub(crate) fn expanded_range(&self, start: usize, end: usize) -> String {
        let mut out = String::new();
        let mut at = start;
        for fold in self
            .folds
            .iter()
            .filter(|f| f.start >= start && f.end <= end)
        {
            out.push_str(&self.text[at..fold.start]);
            out.push_str(&fold.content);
            at = fold.end;
        }
        out.push_str(&self.text[at..end]);
        out
    }

    /// `pos`, or the end of the placeholder it is inside of (`forward`: the one after it).
    fn outside(&self, pos: usize, forward: bool) -> usize {
        self.folds
            .iter()
            .find(|f| f.start < pos && pos < f.end)
            .map_or(pos, |f| if forward { f.end } else { f.start })
    }

    fn prev_boundary(&self) -> usize {
        self.text[..self.cursor]
            .graphemes(true)
            .next_back()
            .map_or(0, |g| self.cursor - g.len())
    }

    fn next_boundary(&self) -> usize {
        self.text[self.cursor..]
            .graphemes(true)
            .next()
            .map_or(self.text.len(), |g| self.cursor + g.len())
    }

    /// Start of the line the cursor is on.
    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    /// End of the line the cursor is on (before its `\n`).
    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }

    /// Start of the word before the cursor (non-word graphemes skipped first).
    fn word_start_before(&self) -> usize {
        let mut pos = self.cursor;
        let mut in_word = false;
        for (i, g) in self.text[..self.cursor].grapheme_indices(true).rev() {
            if is_word(g) {
                in_word = true;
            } else if in_word {
                break;
            }
            pos = i;
        }
        pos
    }

    /// End of the word after the cursor (non-word graphemes skipped first).
    fn word_end_after(&self) -> usize {
        let mut pos = self.cursor;
        let mut in_word = false;
        for (i, g) in self.text[self.cursor..].grapheme_indices(true) {
            if is_word(g) {
                in_word = true;
            } else if in_word {
                break;
            }
            pos = self.cursor + i + g.len();
        }
        pos
    }

    pub(crate) fn move_left(&mut self) {
        self.cursor = self.outside(self.prev_boundary(), false);
    }

    pub(crate) fn move_right(&mut self) {
        self.cursor = self.outside(self.next_boundary(), true);
    }

    pub(crate) fn move_line_start(&mut self) {
        self.cursor = self.line_start();
    }

    pub(crate) fn move_line_end(&mut self) {
        self.cursor = self.line_end();
    }

    pub(crate) fn move_word_left(&mut self) {
        self.cursor = self.outside(self.word_start_before(), false);
    }

    pub(crate) fn move_word_right(&mut self) {
        self.cursor = self.outside(self.word_end_after(), true);
    }

    /// Backspace: the grapheme before the cursor.
    pub(crate) fn delete_back(&mut self) {
        self.delete(self.prev_boundary(), self.cursor);
    }

    /// Delete: the grapheme after the cursor.
    pub(crate) fn delete_forward(&mut self) {
        let end = self.next_boundary();
        self.delete(self.cursor, end);
    }

    /// Ctrl+W: back to the previous whitespace, like a shell (spaces before the cursor first).
    pub(crate) fn delete_space_word_back(&mut self) {
        let mut start = self.cursor;
        let mut in_word = false;
        for (i, g) in self.text[..self.cursor].grapheme_indices(true).rev() {
            if !is_space(g) {
                in_word = true;
            } else if in_word {
                break;
            }
            start = i;
        }
        self.delete(start, self.cursor);
    }

    /// Alt+Backspace: back to the start of the previous word.
    pub(crate) fn delete_word_back(&mut self) {
        self.delete(self.word_start_before(), self.cursor);
    }

    /// Alt+D: up to the end of the next word.
    pub(crate) fn delete_word_forward(&mut self) {
        let end = self.word_end_after();
        self.delete(self.cursor, end);
    }

    /// Ctrl+U: up to the start of the line; at the start of a line, the line break before it.
    pub(crate) fn kill_to_line_start(&mut self) {
        let start = self.line_start();
        if start == self.cursor {
            self.delete_back();
        } else {
            self.delete(start, self.cursor);
        }
    }

    /// Ctrl+K: up to the end of the line; at the end of a line, the line break after it.
    pub(crate) fn kill_to_line_end(&mut self) {
        let end = self.line_end();
        if end == self.cursor {
            self.delete_forward();
        } else {
            self.delete(self.cursor, end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An editor with the text and the cursor where `|` is.
    fn ed(marked: &str) -> Editor {
        let cursor = marked.find('|').unwrap();
        Editor {
            text: marked.replacen('|', "", 1),
            cursor,
            ..Editor::default()
        }
    }

    fn shown(e: &Editor) -> String {
        let mut s = e.text.clone();
        s.insert(e.cursor, '|');
        s
    }

    fn after(marked: &str, op: fn(&mut Editor)) -> String {
        let mut e = ed(marked);
        op(&mut e);
        shown(&e)
    }

    #[test]
    fn clean_normalizes_line_breaks_tabs_and_controls() {
        assert_eq!(clean("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(clean("x\ty"), "x    y");
        assert_eq!(clean("a\u{1b}[2Jb\u{7}c\u{9b}d"), "a[2Jbcd");
        assert_eq!(clean("привет 👋"), "привет 👋");
    }

    #[test]
    fn left_right_and_backspace_step_over_whole_graphemes() {
        // "e" + combining acute, a family emoji (ZWJ sequence), a flag (two regional indicators).
        let family = "👨\u{200d}👩\u{200d}👧";
        let text = format!("e\u{301}{family}🇷🇺|");
        let mut e = ed(&text);
        e.move_left();
        assert_eq!(shown(&e), format!("e\u{301}{family}|🇷🇺"));
        e.move_left();
        assert_eq!(shown(&e), format!("e\u{301}|{family}🇷🇺"));
        e.move_left();
        assert_eq!(shown(&e), format!("|e\u{301}{family}🇷🇺"));
        e.move_left();
        assert_eq!(e.cursor, 0);
        e.move_right();
        assert_eq!(shown(&e), format!("e\u{301}|{family}🇷🇺"));
        e.move_right();
        e.delete_back();
        assert_eq!(shown(&e), "e\u{301}|🇷🇺");
        e.delete_forward();
        assert_eq!(shown(&e), "e\u{301}|");
        e.delete_forward();
        assert_eq!(shown(&e), "e\u{301}|");
        e.delete_back();
        assert_eq!(shown(&e), "|");
        e.delete_back();
        assert_eq!(shown(&e), "|");
    }

    #[test]
    fn insert_cleans_and_moves_the_cursor() {
        let mut e = ed("ab|cd");
        e.insert("X\r\nY\u{1b}");
        assert_eq!(shown(&e), "abX\nY|cd");
    }

    #[test]
    fn home_and_end_stay_on_the_current_line() {
        assert_eq!(
            after("one\ntw|o\nthree", Editor::move_line_start),
            "one\n|two\nthree"
        );
        assert_eq!(
            after("one\ntw|o\nthree", Editor::move_line_end),
            "one\ntwo|\nthree"
        );
        assert_eq!(after("on|e", Editor::move_line_start), "|one");
        assert_eq!(after("on|e", Editor::move_line_end), "one|");
    }

    #[test]
    fn word_movement_uses_letters_digits_and_underscore() {
        assert_eq!(
            after("foo_bar, привет |мир", Editor::move_word_left),
            "foo_bar, |привет мир"
        );
        assert_eq!(
            after("foo_bar, |привет", Editor::move_word_left),
            "|foo_bar, привет"
        );
        assert_eq!(
            after("|foo_bar, привет", Editor::move_word_right),
            "foo_bar|, привет"
        );
        assert_eq!(
            after("foo_bar|, привет", Editor::move_word_right),
            "foo_bar, привет|"
        );
        assert_eq!(after("a\n|b", Editor::move_word_left), "|a\nb");
        assert_eq!(after("|", Editor::move_word_left), "|");
    }

    #[test]
    fn ctrl_w_deletes_back_to_whitespace() {
        assert_eq!(
            after("git commit -m|", Editor::delete_space_word_back),
            "git commit |"
        );
        assert_eq!(
            after("path/to/file.rs  |x", Editor::delete_space_word_back),
            "|x"
        );
        assert_eq!(after("one\n|", Editor::delete_space_word_back), "|");
    }

    #[test]
    fn alt_backspace_and_alt_d_delete_words() {
        assert_eq!(
            after("path/to/file|", Editor::delete_word_back),
            "path/to/|"
        );
        assert_eq!(after("|path/to", Editor::delete_word_forward), "|/to");
    }

    #[test]
    fn ctrl_u_and_ctrl_k_kill_within_the_line_then_join_lines() {
        assert_eq!(after("one\ntw|o", Editor::kill_to_line_start), "one\n|o");
        assert_eq!(after("one\n|two", Editor::kill_to_line_start), "one|two");
        assert_eq!(after("o|ne\ntwo", Editor::kill_to_line_end), "o|\ntwo");
        assert_eq!(after("one|\ntwo", Editor::kill_to_line_end), "one|two");
        assert_eq!(after("|", Editor::kill_to_line_start), "|");
        assert_eq!(after("|", Editor::kill_to_line_end), "|");
    }

    /// "ab [P] cd": the placeholder `[P]` stands for "один\nдва".
    fn folded() -> Editor {
        let mut e = Editor::with("ab один\nдва cd");
        e.fold(3, e.text.len() - 3, "[P x]");
        e
    }

    #[test]
    fn a_placeholder_is_one_unit_for_the_cursor() {
        let mut e = folded();
        assert_eq!(shown(&e), "ab [P x]| cd");
        assert_eq!(e.expanded(), "ab один\nдва cd");
        e.move_left();
        assert_eq!(shown(&e), "ab |[P x] cd");
        e.move_right();
        assert_eq!(shown(&e), "ab [P x]| cd");
        e.move_word_left();
        assert_eq!(shown(&e), "ab |[P x] cd");
        e.move_word_right();
        assert_eq!(shown(&e), "ab [P x]| cd");
        e.set_cursor(5); // inside it, coming from after it
        assert_eq!(shown(&e), "ab |[P x] cd");
        e.set_cursor(0);
        e.set_cursor(5);
        assert_eq!(shown(&e), "ab [P x]| cd");
        e.set_cursor(5);
        assert_eq!(shown(&e), "ab |[P x] cd");
    }

    #[test]
    fn editing_next_to_a_placeholder_keeps_it_and_deleting_in_it_removes_it() {
        let mut e = folded();
        e.insert("!");
        e.set_cursor(0);
        e.insert(">> ");
        assert_eq!(e.text(), ">> ab [P x]! cd");
        assert_eq!(e.expanded(), ">> ab один\nдва! cd");
        e.set_cursor(6);
        e.delete_back();
        assert_eq!(e.expanded(), ">> abодин\nдва! cd");
        for (op, want) in [
            (Editor::delete_back as fn(&mut Editor), "ab  cd"),
            (Editor::delete_space_word_back, "ab  cd"),
            (Editor::delete_word_back, "ab  cd"),
        ] {
            let mut e = folded();
            op(&mut e);
            assert_eq!((e.expanded().as_str(), e.has_folds()), (want, false));
        }
        let mut e = folded();
        e.move_left();
        e.delete_forward();
        assert_eq!(shown(&e), "ab | cd");
        let mut e = folded();
        e.kill_to_line_start();
        assert_eq!((shown(&e).as_str(), e.has_folds()), ("| cd", false));
    }

    /// An editor with `parts`, of which those between `<` and `>` were pasted.
    fn with_pastes(parts: &str) -> Editor {
        let mut e = Editor::default();
        for part in parts.split('<') {
            let (pasted, typed) = part.split_once('>').unwrap_or(("", part));
            let start = e.cursor();
            e.insert(pasted);
            e.mark_pasted(start, e.cursor());
            e.insert(typed);
        }
        e
    }

    #[test]
    fn the_typed_words_leave_out_the_pasted_ones() {
        for (parts, typed) in [
            ("see <log @s:a end> and @s:b", Some("see \n and @s:b")),
            ("<@s:a>", Some("\n")),
            ("<@s:a >@s:a", Some("\n@s:a")),
            // The rest of an address may be pasted, the words behind it are not part of it.
            ("(@s:<doc://1 @s:a> x", Some("(@s:doc://1\n x")),
            ("@s:doc:<//1@>/2", Some("@s:doc://1@/2")),
            ("no names <in it>", None),
            ("@s:b", None),
        ] {
            let e = with_pastes(parts);
            assert_eq!(e.typed().as_deref(), typed, "{parts}");
            let mut twice = Editor::with("a ");
            twice.append(&e, |_| None);
            let typed = typed.map(|typed| format!("a {typed}"));
            assert_eq!(twice.typed(), typed, "{parts}");
            assert_eq!(twice.expanded(), format!("a {}", e.expanded()));
        }
    }

    #[test]
    fn a_pasted_part_stays_pasted_under_changes() {
        let paste = || with_pastes("a <one @s:a two> b");
        let mut e = paste();
        e.set_cursor(6);
        e.insert("@s:b ");
        assert_eq!(e.text(), "a one @s:b @s:a two b");
        assert_eq!(e.typed().as_deref(), Some("a \n@s:b \n b"));
        // What is left of it, before and behind the change.
        let mut e = paste();
        e.replace(0, 6, "");
        assert_eq!(
            (e.text(), e.typed().as_deref()),
            ("@s:a two b", Some("\n b"))
        );
        let mut e = paste();
        e.replace(10, 16, "!");
        assert_eq!(
            (e.text(), e.typed().as_deref()),
            ("a one @s:a!", Some("a \n!"))
        );
        // Chosen from the list in its place: the user's own.
        let mut e = paste();
        e.replace(6, 10, "@s:doc");
        assert_eq!(e.typed(), None);
        let mut e = paste();
        e.fold(2, 14, "[P]");
        assert_eq!(e.typed().as_deref(), Some("a \n b"));
        e.delete_back();
        assert_eq!((e.text(), e.typed()), ("a  b", None));
        let mut e = paste();
        e.set_edited("new one @s:a two and @s:b");
        assert_eq!(e.typed().as_deref(), Some("new \n and @s:b"));
        e.set("one @s:a two");
        assert_eq!(e.typed(), None);
    }

    /// Another program changed the text: a pasted line that is still there whole stays pasted.
    #[test]
    fn a_changed_text_is_compared_with_the_pasted_one_by_lines() {
        let paste = "why? <one @s:a\ntwo\nthree @s:b  >\n@s:c";
        for (edited, typed) in [
            // A line deleted, the blanks at the end of another one dropped.
            ("why? one @s:a\nthree @s:b\n@s:c", Some("why? \n\n\n\n@s:c")),
            // Moved and indented.
            ("    three @s:b\nwhy? @s:c", Some("    \n\nwhy? @s:c")),
            ("one @s:a and @s:c", Some("\n and @s:c")),
            // Changed inside, and new.
            ("one more @s:a\nnew @s:d", None),
        ] {
            let mut e = with_pastes(paste);
            e.set_edited(edited);
            assert_eq!(e.typed().as_deref(), typed, "{edited}");
        }
        // Two pasted lines that share a word, now in one line.
        let mut e = with_pastes("<x @s:a y>\n<y @s:b>");
        e.set_edited("x @s:a y @s:b");
        assert_eq!(e.typed().as_deref(), Some("\n"));
    }

    #[test]
    fn set_cursor_snaps_to_a_grapheme_boundary() {
        let mut e = ed("ae\u{301}b|");
        e.set_cursor(2); // inside "e" + combining acute
        assert_eq!(e.cursor, 1);
        e.set_cursor(100);
        assert_eq!(e.cursor, e.text.len());
    }
}
