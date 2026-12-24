//! The table of a font that says which characters its codes stand for (`/ToUnicode`). The library
//! has a reader of its own, but it walks over every code of every range, up to 2^32 of them, and
//! when it cannot read the table it takes the codes for Latin letters without saying so.

use std::collections::{BTreeMap, HashMap};

/// Most entries kept: a font with two-byte codes has no more codes.
const MAX_ENTRIES: usize = 1 << 16;
/// Most ranges of valid codes kept: they are searched for every code.
const MAX_CODE_SPACES: usize = 64;

/// A code: how many bytes it has, and their value.
type Code = (usize, u32);

#[derive(Debug, Default)]
pub(super) struct CharMap {
    /// UTF-16 units of single codes.
    chars: HashMap<Code, Vec<u16>>,
    /// By the first code of a range: the last one, and the units of the first; the last unit
    /// grows with the code.
    ranges: BTreeMap<Code, (u32, Vec<u16>)>,
    /// The first and the last code: each byte of a code is between theirs.
    spaces: Vec<(Vec<u8>, Vec<u8>)>,
}

impl CharMap {
    /// `None`: `table` has no characters.
    pub(super) fn read(table: &[u8]) -> Option<Self> {
        let mut map = Self::default();
        let mut tokens = Tokens(table);
        while let Some(token) = tokens.next() {
            match token {
                Token::Word(b"begincodespacerange") => map.read_spaces(&mut tokens),
                Token::Word(b"beginbfchar") => map.read_chars(&mut tokens),
                Token::Word(b"beginbfrange") => map.read_ranges(&mut tokens),
                _ => {}
            }
        }
        (map.entries() > 0).then_some(map)
    }

    /// The characters of a code; `None`: the table does not have it.
    pub(super) fn get(&self, code: Code) -> Option<String> {
        let units = match self.chars.get(&code) {
            Some(units) => units.clone(),
            None => {
                let (first, (last, units)) = self.ranges.range(..=code).next_back()?;
                if first.0 != code.0 || code.1 > *last {
                    return None;
                }
                let mut units = units.clone();
                if let Some(unit) = units.last_mut() {
                    *unit = unit.wrapping_add((code.1 - first.1) as u16);
                }
                units
            }
        };
        // Programs write these for a sign they do not know either.
        let known = String::from_utf16(&units).ok()?;
        (!known.contains(['\0', '\u{FFFD}'])).then_some(known)
    }

    /// How many bytes the code at the start of `bytes` has.
    pub(super) fn code_length(&self, bytes: &[u8]) -> usize {
        let fits = |(first, last): &&(Vec<u8>, Vec<u8>)| {
            bytes.len() >= first.len()
                && std::iter::zip(first, last)
                    .zip(bytes)
                    .all(|((first, last), byte)| (first..=last).contains(&byte))
        };
        let lengths = self
            .spaces
            .iter()
            .filter(fits)
            .map(|(first, _)| first.len());
        lengths.min().unwrap_or(2)
    }

    fn entries(&self) -> usize {
        self.chars.len() + self.ranges.len()
    }

    fn read_spaces(&mut self, tokens: &mut Tokens<'_>) {
        while let Some(Token::Hex(first)) = tokens.next() {
            let Some(Token::Hex(last)) = tokens.next() else {
                return;
            };
            let fits = (1..=4).contains(&first.len()) && first.len() == last.len();
            if fits && self.spaces.len() < MAX_CODE_SPACES {
                self.spaces.push((first, last));
            }
        }
    }

    /// `<code> <characters>`.
    fn read_chars(&mut self, tokens: &mut Tokens<'_>) {
        while let Some(Token::Hex(at)) = tokens.next() {
            match tokens.next() {
                Some(Token::Hex(characters)) => self.keep(code(&at), &characters),
                // The name of a sign instead of its characters.
                Some(Token::Word([b'/', ..])) => {}
                _ => return,
            }
        }
    }

    /// `<first> <last> <characters of the first>` or `<first> <last> [<characters> ...]`.
    fn read_ranges(&mut self, tokens: &mut Tokens<'_>) {
        while let Some(Token::Hex(first)) = tokens.next() {
            let Some(Token::Hex(last)) = tokens.next() else {
                return;
            };
            let (first, last) = (code(&first), code(&last));
            match tokens.next() {
                Some(Token::Hex(characters)) => {
                    if let (Some(first), Some(last)) = (first, last)
                        && self.entries() < MAX_ENTRIES
                    {
                        self.ranges.insert(first, (last.1, units(&characters)));
                    }
                }
                Some(Token::Open) => self.read_list(first, last, tokens),
                _ => return,
            }
        }
    }

    fn read_list(&mut self, first: Option<Code>, last: Option<Code>, tokens: &mut Tokens<'_>) {
        let mut next = first;
        while let Some(Token::Hex(characters)) = tokens.next() {
            self.keep(next, &characters);
            next = next
                .filter(|next| last.is_some_and(|last| next.1 < last.1))
                .map(|(length, value)| (length, value + 1));
        }
    }

    fn keep(&mut self, at: Option<Code>, characters: &[u8]) {
        if let Some(at) = at.filter(|_| self.entries() < MAX_ENTRIES) {
            self.chars.insert(at, units(characters));
        }
    }
}

/// `None`: a code has one to four bytes.
pub(super) fn code(bytes: &[u8]) -> Option<Code> {
    let value = bytes.iter().fold(0, |all, &b| (all << 8) | u32::from(b));
    (1..=4)
        .contains(&bytes.len())
        .then_some((bytes.len(), value))
}

fn units(characters: &[u8]) -> Vec<u16> {
    let unit = |two: &[u8]| two.iter().fold(0, |all, &b| (all << 8) | u16::from(b));
    characters.chunks(2).map(unit).collect()
}

/// A piece of a program in PostScript, the language of these tables and of old fonts.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Token<'a> {
    /// `<0041>`.
    Hex(Vec<u8>),
    /// `[`.
    Open,
    /// `]`.
    Close,
    /// Anything else, a name with its slash.
    Word(&'a [u8]),
}

/// The pieces of the rest of a program.
pub(super) struct Tokens<'a>(pub(super) &'a [u8]);

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Token<'a>> {
        loop {
            let first = *self.0.first()?;
            match first {
                b'%' => _ = self.up_to(|b| matches!(b, b'\r' | b'\n')),
                b'<' if self.0.get(1) != Some(&b'<') => {
                    self.drop_byte();
                    let digits = self.up_to(|b| b == b'>');
                    self.drop_byte();
                    return Some(Token::Hex(hex(digits)));
                }
                b'[' | b']' => {
                    self.drop_byte();
                    return Some(if first == b'[' {
                        Token::Open
                    } else {
                        Token::Close
                    });
                }
                b'<' => {
                    self.drop_byte();
                    self.drop_byte();
                }
                b if ends_word(b) && b != b'/' => self.drop_byte(),
                _ => {
                    let rest = self.0;
                    self.drop_byte();
                    let more = self.up_to(ends_word).len();
                    return Some(Token::Word(&rest[..=more]));
                }
            }
        }
    }
}

impl<'a> Tokens<'a> {
    fn drop_byte(&mut self) {
        self.0 = self.0.get(1..).unwrap_or_default();
    }

    /// What stands before the first byte that is an `end`.
    fn up_to(&mut self, end: impl Fn(u8) -> bool) -> &'a [u8] {
        let length = self.0.iter().position(|&b| end(b));
        let (taken, rest) = self.0.split_at(length.unwrap_or(self.0.len()));
        self.0 = rest;
        taken
    }
}

fn ends_word(b: u8) -> bool {
    b.is_ascii_whitespace() || b == 0 || b"()<>[]{}/%".contains(&b)
}

/// The bytes of hexadecimal digits; what is none is left out.
fn hex(digits: &[u8]) -> Vec<u8> {
    let digits: Vec<u8> = digits
        .iter()
        .filter_map(|&b| char::from(b).to_digit(16))
        .map(|digit| digit as u8)
        .collect();
    let byte = |two: &[u8]| (two[0] << 4) | two.get(1).copied().unwrap_or(0);
    digits.chunks(2).map(byte).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_codes_ranges_and_lists() {
        let map = CharMap::read(
            b"1 begincodespacerange <00> <7F> <8000> <FFFF> endcodespacerange\n\
              2 beginbfchar <01> <00660069> <02>/space <03><FFFD> endbfchar % <04> <0041>\n\
              2 beginbfrange <8000> <8002> <0410> <8010> <8012> [<0041> <0042>] endbfrange",
        )
        .unwrap();
        let at = |bytes: &[u8]| map.get(code(bytes).unwrap());
        assert_eq!(at(&[1]).as_deref(), Some("fi"));
        assert_eq!(at(&[0x80, 2]).as_deref(), Some("В"));
        assert_eq!(at(&[0x80, 0x11]).as_deref(), Some("B"));
        for unknown in [&[2][..], &[3], &[4], &[0, 1], &[0x80, 3], &[0x80, 0x12]] {
            assert_eq!(at(unknown), None, "{unknown:?}");
        }
        assert_eq!(map.code_length(&[1, 0x80]), 1);
        assert_eq!(map.code_length(&[0x80, 1]), 2);
    }

    #[test]
    fn a_table_without_characters_is_none() {
        for table in ["", "begincmap endcmap", "beginbfchar <01", "\u{1}\u{2}"] {
            assert!(CharMap::read(table.as_bytes()).is_none(), "{table}");
        }
    }

    /// Two ranges over all codes of four bytes, one with too short a list.
    #[test]
    fn a_range_costs_the_same_whatever_its_length() {
        let map = CharMap::read(
            b"beginbfrange <00000000> <FFFFFFFF> [<0041> <0042>] \
              <00000002> <FFFFFFFF> <0041> endbfrange",
        )
        .unwrap();
        assert_eq!(map.entries(), 3);
        assert_eq!(map.get((4, 1)).as_deref(), Some("B"));
        assert_eq!(map.get((4, 3)).as_deref(), Some("B"));
    }
}
