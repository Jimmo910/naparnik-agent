//! Outputs that did not fit into the result of a call. They stay in memory whole until the end of
//! the conversation, and the model reads them in parts by id, like the output of a background
//! command.

use std::collections::VecDeque;

use super::model_text;

/// Bytes kept of all outputs together; the oldest output goes first. One output has at most about
/// [`super::OUTPUT_BYTES`].
pub(super) const KEPT_BYTES: usize = 8 * 1024 * 1024;

/// Where a part of a kept output was asked to begin; by default after the part read last.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PartAt<'a> {
    /// The character to start from, counted from 1 like the line in front of a part.
    pub offset: Option<usize>,
    /// Plain text: start at the line of its first match at or after `offset`.
    pub search: Option<&'a str>,
}

#[derive(Debug)]
struct Entry {
    id: u32,
    command: String,
    text: String,
    /// Bytes of `text` in the parts read so far.
    read: usize,
}

impl Entry {
    fn part(&mut self, at: PartAt<'_>, max_chars: usize) -> String {
        match at.search {
            Some(search) => self.found(search, at.offset, max_chars),
            None => self.read_on(at.offset, max_chars),
        }
    }

    /// The byte of the character `offset`; `None` past the end.
    fn byte_of(&self, offset: usize) -> Option<usize> {
        let mut characters = self.text.char_indices();
        characters.nth(offset.saturating_sub(1)).map(|(at, _)| at)
    }

    /// The next part, or the one that starts at `offset`.
    fn read_on(&mut self, offset: Option<usize>, max_chars: usize) -> String {
        if let Some(offset) = offset {
            let Some(at) = self.byte_of(offset) else {
                return model_text::past_end(self.id, self.text.chars().count());
            };
            self.read = at;
        }
        self.next_part(max_chars)
    }

    /// The part from the line of the next match of `search`, after the number of all matches.
    fn found(&mut self, search: &str, offset: Option<usize>, max_chars: usize) -> String {
        let count = self.text.matches(search).count();
        let start = offset.map_or(Some(0), |offset| self.byte_of(offset));
        let found = start.and_then(|start| Some(start + self.text[start..].find(search)?));
        let Some(found) = found else {
            return model_text::not_found(self.id, count);
        };
        let line = self.text[..found].rfind('\n').map_or(0, |end| end + 1);
        // A line too long for the part to reach the match starts at the match.
        let reaches = self.text[line..found + search.len()].chars().count() <= max_chars;
        self.read = if reaches { line } else { found };
        let part = self.next_part(max_chars);
        format!("{}\n{part}", model_text::matches(count))
    }

    fn next_part(&mut self, max_chars: usize) -> String {
        let rest = &self.text[self.read..];
        let part = first_lines(rest, max_chars.max(1));
        let last = part.len() == rest.len();
        let before = self.text[..self.read].chars().count();
        let shown = (before + 1, before + part.chars().count());
        let total = self.text.chars().count();
        let head = model_text::part(self.id, &self.command, shown, total);
        let out = format!("{head}\n{part}");
        self.read = if last { 0 } else { self.read + part.len() };
        out
    }
}

/// The start of `text`, at most `max_chars` characters: whole lines, unless the first is longer.
fn first_lines(text: &str, max_chars: usize) -> &str {
    let Some((end, _)) = text.char_indices().nth(max_chars) else {
        return text;
    };
    let end = text[..end].rfind('\n').map_or(end, |at| at + 1);
    &text[..end]
}

/// Oldest first.
#[derive(Debug, Default)]
pub(super) struct Kept(VecDeque<Entry>);

impl Kept {
    pub(super) fn add(&mut self, id: u32, command: &str, text: String) {
        self.0.push_back(Entry {
            id,
            command: command.to_owned(),
            text,
            read: 0,
        });
        while self.0.iter().map(|entry| entry.text.len()).sum::<usize>() > KEPT_BYTES {
            self.0.pop_front();
        }
    }

    /// The part `at` asks for, with a line in front that says which it is; without a place the
    /// one after the part read last, after the last part the first again. `None`: no such output.
    pub(super) fn part(&mut self, id: u32, at: PartAt<'_>, max_chars: usize) -> Option<String> {
        let entry = self.0.iter_mut().find(|entry| entry.id == id)?;
        Some(entry.part(at, max_chars))
    }
}
