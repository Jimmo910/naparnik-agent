//! A font of a PDF as far as text needs it: which characters its codes stand for, and how wide
//! they are (a gap between two pieces of text is a space only when it is wider than the text).

use std::collections::BTreeMap;

use lopdf::{Dictionary, Document, Object};

use super::cmap::{self, CharMap};
use super::signs::{self, Signs};

/// Stands for text whose characters the file does not tell; one for a whole run of it.
pub(super) const UNKNOWN: char = '\u{FFFD}';

/// The table of characters of one font unpacks to at most this.
const MAX_CMAP_BYTES: usize = 1024 * 1024;
/// Most widths read for one font: twice the codes there are. The list may name the same long
/// array again and again.
const MAX_WIDTHS: usize = 1 << 17;
/// The width of a character the font says nothing about, in thousandths of the font size, for a
/// font with two-byte codes (the default of the format).
const USUAL_WIDE: f32 = 1000.0;

/// What the codes stand for.
enum Codes {
    OneByte(Signs),
    /// By the table of the font; `two_bytes`: whatever lengths of codes it names.
    Table {
        table: CharMap,
        two_bytes: bool,
    },
    /// The codes are UTF-16 themselves.
    Utf16,
    /// The codes number the glyphs, and there is no table.
    Unknown,
}

pub(super) struct Font {
    codes: Codes,
    two_bytes: bool,
    /// By the first code of a range: its last code and the width of each.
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

impl Font {
    pub(super) fn new(doc: &Document, dict: &Dictionary) -> Self {
        let table = dict.get_deref(b"ToUnicode", doc);
        let table = table
            .and_then(Object::as_stream)
            .and_then(|table| table.get_plain_content_with_limit(MAX_CMAP_BYTES))
            .ok()
            .and_then(|table| CharMap::read(&table));
        if is_kind(dict, b"Type0") {
            Self::wide(doc, dict, table)
        } else {
            Self::simple(doc, dict, table.as_ref())
        }
    }

    fn wide(doc: &Document, dict: &Dictionary, table: Option<CharMap>) -> Self {
        let encoding = dict.get_deref(b"Encoding", doc).and_then(Object::as_name);
        let encoding = encoding.unwrap_or_default();
        let codes = match table {
            Some(table) => Codes::Table {
                table,
                two_bytes: encoding.starts_with(b"Identity"),
            },
            None if is_utf16(encoding) => Codes::Utf16,
            None => Codes::Unknown,
        };
        let mut font = Self {
            codes,
            two_bytes: true,
            widths: BTreeMap::new(),
            usual: USUAL_WIDE,
        };
        font.read_wide(doc, dict);
        font
    }

    fn simple(doc: &Document, dict: &Dictionary, table: Option<&CharMap>) -> Self {
        let signs = signs::of(doc, dict, table);
        let base = name(dict, b"BaseFont").unwrap_or_default();
        let usual = |sign: &Option<String>| signs::usual_width(base, sign.as_deref());
        let usual = signs.iter().map(usual);
        let widths = (0..).zip(usual).map(|(code, width)| (code, (code, width)));
        let mut font = Self {
            widths: widths.collect(),
            codes: Codes::OneByte(signs),
            two_bytes: false,
            usual: 0.0,
        };
        font.read_simple(doc, dict);
        font
    }

    /// Adds the characters of `bytes` to `out`, until there are `most` bytes of them.
    pub(super) fn decode(&self, bytes: &[u8], out: &mut String, most: usize) {
        match &self.codes {
            Codes::OneByte(signs) => {
                for &code in bytes {
                    if out.len() >= most {
                        return;
                    }
                    add(out, signs[usize::from(code)].as_deref());
                }
            }
            Codes::Table { table, two_bytes } => {
                let mut rest = bytes;
                while !rest.is_empty() && out.len() < most {
                    let length = if *two_bytes {
                        2
                    } else {
                        table.code_length(rest)
                    };
                    let (code, after) = rest.split_at(length.min(rest.len()));
                    let sign = cmap::code(code).and_then(|code| table.get(code));
                    add(out, sign.as_deref());
                    rest = after;
                }
            }
            Codes::Utf16 => {
                let units = bytes.chunks(2).map(|unit| match unit {
                    [high, low] => u16::from_be_bytes([*high, *low]),
                    _ => UNKNOWN as u16,
                });
                for sign in char::decode_utf16(units) {
                    let sign = sign.ok().map(String::from);
                    add(out, sign.as_deref());
                }
            }
            Codes::Unknown if bytes.is_empty() => {}
            Codes::Unknown => add(out, None),
        }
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
    fn read_simple(&mut self, doc: &Document, dict: &Dictionary) {
        let first = dict.get_deref(b"FirstChar", doc).ok().and_then(code);
        let widths = dict.get_deref(b"Widths", doc).and_then(Object::as_array);
        if let (Some(first), Ok(widths)) = (first, widths) {
            let widths = &widths[..widths.len().min(256)];
            self.keep_list(doc, first, widths, glyph_scale(doc, dict));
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
        let mut left = MAX_WIDTHS;
        let mut rest = list.iter().filter_map(|o| doc.dereference(o).ok());
        while let (Some((_, first)), Some((_, second))) = (rest.next(), rest.next()) {
            let Some(first) = code(first).filter(|_| left > 0) else {
                return;
            };
            left -= 1;
            if let Ok(widths) = second.as_array() {
                let widths = &widths[..widths.len().min(left)];
                left -= widths.len();
                self.keep_list(doc, first, widths, 1.0);
            } else if let (Some(last), Some((_, width))) = (code(second), rest.next())
                && let Some(width) = number(doc, width)
            {
                self.widths.insert(first, (last, width));
            }
        }
    }
}

fn add(out: &mut String, sign: Option<&str>) {
    match sign {
        Some(sign) => out.push_str(sign),
        None if out.ends_with(UNKNOWN) => {}
        None => out.push(UNKNOWN),
    }
}

/// The encodings of the format for Chinese, Japanese and Korean whose codes are characters, such
/// as `UniJIS-UTF16-H`; the others need tables that are not in the file.
fn is_utf16(encoding: &[u8]) -> bool {
    let has = |part: &[u8]| encoding.windows(part.len()).any(|at| at == part);
    encoding.starts_with(b"Uni") && (has(b"UCS2") || has(b"UTF16"))
}

/// What the widths are multiplied by to be thousandths of the font size: a Type 3 font has units
/// of its own.
fn glyph_scale(doc: &Document, dict: &Dictionary) -> f32 {
    if !is_kind(dict, b"Type3") {
        return 1.0;
    }
    let matrix = dict
        .get_deref(b"FontMatrix", doc)
        .and_then(Object::as_array);
    let across = matrix.ok().and_then(|m| number(doc, m.first()?));
    across.map_or(1.0, |across| across * 1000.0)
}

pub(super) fn is_kind(font: &Dictionary, kind: &[u8]) -> bool {
    name(font, b"Subtype") == Some(kind)
}

pub(super) fn name<'a>(dict: &'a Dictionary, key: &[u8]) -> Option<&'a [u8]> {
    dict.get(key).and_then(Object::as_name).ok()
}

/// A character code; no font has one past two bytes here.
fn code(object: &Object) -> Option<u16> {
    u16::try_from(object.as_i64().ok()?).ok()
}

pub(super) fn number(doc: &Document, object: &Object) -> Option<f32> {
    doc.dereference(object).ok()?.1.as_float().ok()
}
