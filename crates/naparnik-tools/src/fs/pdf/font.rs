//! A font of a PDF as far as text needs it: which characters its codes stand for, and how wide
//! they are (a gap between two pieces of text is a space only when it is wider than the text).

use std::collections::BTreeMap;

use lopdf::{Dictionary, Document, Encoding, Object};

/// The table of characters of one font unpacks to at most this.
const MAX_CMAP_BYTES: usize = 1024 * 1024;
/// How many bytes of a string are decoded before the size of the text is looked at: a table may
/// give a long text for one code. A whole number of codes of one to four bytes.
const DECODED_AT_ONCE: usize = 120;
/// The width of a character the font says nothing about, in thousandths of the font size.
const USUAL_WIDTH: f32 = 500.0;
/// The same for a font with two-byte codes (the default of the format).
const USUAL_WIDE: f32 = 1000.0;

pub(super) struct Font<'a> {
    /// `None`: the file does not say which characters the codes stand for.
    encoding: Option<Encoding<'a>>,
    two_bytes: bool,
    /// By the first code of a range: its last code and the width of each. The keys are two-byte
    /// codes, so a hostile list cannot grow it without end.
    widths: BTreeMap<u16, (u16, f32)>,
    usual: f32,
}

/// The room a string takes, in units of the font size.
pub(super) struct Room {
    pub(super) width: f32,
    pub(super) glyphs: usize,
    /// One-byte spaces, which the word spacing widens.
    pub(super) spaces: usize,
}

impl<'a> Font<'a> {
    pub(super) fn new(doc: &'a Document, dict: &'a Dictionary) -> Self {
        let kind = name(dict, b"Subtype");
        let two_bytes = kind == Some(b"Type0".as_slice());
        let encoding = has_characters(doc, dict, two_bytes)
            .then(|| dict.get_font_encoding_with_limit(doc, MAX_CMAP_BYTES).ok())
            .flatten();
        let mut font = Self {
            encoding,
            two_bytes,
            widths: BTreeMap::new(),
            usual: if two_bytes { USUAL_WIDE } else { USUAL_WIDTH },
        };
        if two_bytes {
            font.read_wide(doc, dict);
        } else {
            font.read_simple(doc, dict, glyph_scale(doc, dict, kind));
        }
        font
    }

    /// Adds the characters of `bytes` to `out`, until there are `most` bytes of them; `false`: they
    /// are not known.
    pub(super) fn decode(&self, bytes: &[u8], out: &mut String, most: usize) -> bool {
        let Some(encoding) = &self.encoding else {
            return false;
        };
        for part in bytes.chunks(DECODED_AT_ONCE) {
            if out.len() >= most {
                break;
            }
            if encoding.write_to_string(part, out).is_err() {
                return false;
            }
        }
        true
    }

    pub(super) fn room(&self, bytes: &[u8]) -> Room {
        let step = if self.two_bytes { 2 } else { 1 };
        let mut room = Room {
            width: 0.0,
            glyphs: 0,
            spaces: 0,
        };
        for code in bytes.chunks(step) {
            let code = code.iter().fold(0, |all, &b| (all << 8) | u16::from(b));
            room.width += self.width(code) / 1000.0;
            room.glyphs += 1;
            room.spaces += usize::from(!self.two_bytes && code == 32);
        }
        room
    }

    fn width(&self, code: u16) -> f32 {
        match self.widths.range(..=code).next_back() {
            Some((_, &(last, width))) if code <= last => width,
            _ => self.usual,
        }
    }

    /// The widths of the codes from `first` on, one after another.
    fn keep_list(&mut self, doc: &Document, first: u16, widths: &[Object], scale: f32) {
        for (code, width) in (first..=u16::MAX).zip(widths) {
            if let Some(width) = number(doc, width) {
                self.widths.insert(code, (code, width * scale));
            }
        }
    }

    /// `/Widths` of a font with one-byte codes, from `/FirstChar` on.
    fn read_simple(&mut self, doc: &Document, dict: &Dictionary, scale: f32) {
        let first = dict.get_deref(b"FirstChar", doc).ok().and_then(code);
        let widths = dict.get_deref(b"Widths", doc).and_then(Object::as_array);
        if let (Some(first), Ok(widths)) = (first, widths) {
            self.keep_list(doc, first, widths, scale);
        }
    }

    /// `/W` and `/DW` of the font behind one with two-byte codes. `/W` mixes two forms:
    /// `first [w1 w2 ...]` and `first last w`.
    fn read_wide(&mut self, doc: &Document, dict: &Dictionary) {
        let behind = dict
            .get_deref(b"DescendantFonts", doc)
            .and_then(Object::as_array)
            .ok()
            .and_then(|fonts| doc.dereference(fonts.first()?).ok())
            .and_then(|(_, font)| font.as_dict().ok());
        let Some(behind) = behind else {
            return;
        };
        if let Some(usual) = behind.get(b"DW").ok().and_then(|w| number(doc, w)) {
            self.usual = usual;
        }
        let Ok(list) = behind.get_deref(b"W", doc).and_then(Object::as_array) else {
            return;
        };
        let mut rest = list.iter().filter_map(|o| doc.dereference(o).ok());
        while let (Some((_, first)), Some((_, second))) = (rest.next(), rest.next()) {
            let Some(first) = code(first) else {
                return;
            };
            if let Ok(widths) = second.as_array() {
                self.keep_list(doc, first, widths, 1.0);
            } else if let (Some(last), Some((_, width))) = (code(second), rest.next())
                && let Some(width) = number(doc, width)
            {
                self.widths.insert(first, (last, width));
            }
        }
    }
}

/// Whether the file says what the codes stand for. A font with two-byte codes that number its
/// glyphs needs a table of characters; without one the library would read them as Latin letters.
fn has_characters(doc: &Document, dict: &Dictionary, two_bytes: bool) -> bool {
    let named = name(dict, b"Encoding").is_some_and(|encoding| !encoding.starts_with(b"Identity"));
    !two_bytes
        || named
        || dict
            .get_deref(b"ToUnicode", doc)
            .is_ok_and(|table| table.as_stream().is_ok())
}

/// What the widths are multiplied by to be thousandths of the font size: a Type 3 font has units
/// of its own.
fn glyph_scale(doc: &Document, dict: &Dictionary, kind: Option<&[u8]>) -> f32 {
    if kind != Some(b"Type3".as_slice()) {
        return 1.0;
    }
    let matrix = dict
        .get_deref(b"FontMatrix", doc)
        .and_then(Object::as_array);
    let across = matrix.ok().and_then(|m| number(doc, m.first()?));
    across.map_or(1.0, |across| across * 1000.0)
}

fn name<'a>(dict: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    dict.get(key).and_then(Object::as_name).ok()
}

/// A character code; no font has one past two bytes here.
fn code(object: &Object) -> Option<u16> {
    u16::try_from(object.as_i64().ok()?).ok()
}

pub(super) fn number(doc: &Document, object: &Object) -> Option<f32> {
    doc.dereference(object).ok()?.1.as_float().ok()
}
