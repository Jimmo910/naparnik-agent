//! A font of a PDF as far as text needs it: which characters its codes stand for, and how wide
//! they are (a gap between two pieces of text is a space only when it is wider than the text).

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use lopdf::{Dictionary, Document, Object};
use tokio_util::sync::CancellationToken;

use super::cmap::{self, CharMap};
use super::signs::{self, Signs};

/// Stands for text whose characters the file does not tell; one for a whole run of it.
pub(super) const UNKNOWN: char = '\u{FFFD}';

/// The table of characters of one font unpacks to at most this.
const MAX_CMAP_BYTES: usize = 1024 * 1024;
/// Most widths read for one font: twice the codes there are. The list may name the same long
/// array again and again.
const MAX_WIDTHS: usize = 1 << 17;
/// About what one width takes in the map.
const WIDTH_BYTES: usize = 32;
/// Most fonts kept at a time.
const MAX_FONTS: usize = 32;
/// About the most memory the kept fonts take together; the largest single one takes some 10 MB.
const MAX_FONTS_BYTES: usize = 64 * 1024 * 1024;
/// The width of a character the font says nothing about, in thousandths of the font size, for a
/// font with two-byte codes (the default of the format).
const USUAL_WIDE: f32 = 1000.0;

/// The fonts of a call that were read already. Nothing else holds a font for longer than one
/// string, so these limits are those of all fonts.
#[derive(Default)]
pub(super) struct Fonts {
    /// By the address of the font's dictionary, which lives as long as the document.
    kept: HashMap<*const Dictionary, Rc<Font>>,
    size: usize,
}

impl Fonts {
    pub(super) fn get(
        &mut self,
        doc: &Document,
        dict: &Dictionary,
        stop: &CancellationToken,
    ) -> Rc<Font> {
        let key = std::ptr::from_ref(dict);
        if let Some(font) = self.kept.get(&key) {
            return Rc::clone(font);
        }
        let font = Rc::new(Font::new(doc, dict, stop));
        self.keep(key, &font, font.size());
        font
    }

    /// Without room for one more all others go: they can be read again.
    fn keep(&mut self, key: *const Dictionary, font: &Rc<Font>, size: usize) {
        if self.kept.len() >= MAX_FONTS || self.size + size > MAX_FONTS_BYTES {
            self.kept.clear();
            self.size = 0;
        }
        self.kept.insert(key, Rc::clone(font));
        self.size += size;
    }
}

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
    /// After the `stop` only a part of it is read, and nobody asks for more.
    pub(super) fn new(doc: &Document, dict: &Dictionary, stop: &CancellationToken) -> Self {
        let table = dict.get_deref(b"ToUnicode", doc);
        let table = table
            .and_then(Object::as_stream)
            .and_then(|table| table.get_plain_content_with_limit(MAX_CMAP_BYTES))
            .ok()
            .and_then(|table| CharMap::read(&table, stop));
        if is_kind(dict, b"Type0") {
            Self::wide(doc, dict, table, stop)
        } else {
            Self::simple(doc, dict, table.as_ref(), stop)
        }
    }

    /// About how many bytes of memory it takes.
    fn size(&self) -> usize {
        let codes = match &self.codes {
            Codes::OneByte(signs) => signs::size(signs),
            Codes::Table { table, .. } => table.size(),
            Codes::Utf16 | Codes::Unknown => 0,
        };
        codes + self.widths.len() * WIDTH_BYTES
    }

    fn wide(
        doc: &Document,
        dict: &Dictionary,
        table: Option<CharMap>,
        stop: &CancellationToken,
    ) -> Self {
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
            widths: BTreeMap::new(),
            usual: USUAL_WIDE,
        };
        font.read_wide(doc, dict, stop);
        font
    }

    fn simple(
        doc: &Document,
        dict: &Dictionary,
        table: Option<&CharMap>,
        stop: &CancellationToken,
    ) -> Self {
        let signs = signs::of(doc, dict, table, stop);
        let base = signs::base_font(dict);
        let usual = |sign: &Option<String>| signs::usual_width(base, sign.as_deref());
        let usual = signs.iter().map(usual);
        let widths = (0..).zip(usual).map(|(code, width)| (code, (code, width)));
        let mut font = Self {
            widths: widths.collect(),
            codes: Codes::OneByte(signs),
            usual: 0.0,
        };
        font.read_simple(doc, dict);
        font
    }

    /// Adds the characters of `bytes` to `out`, until there are `most` bytes of them or the
    /// `stop` comes: one string may be a whole drawing.
    pub(super) fn decode(
        &self,
        bytes: &[u8],
        out: &mut String,
        most: usize,
        stop: &CancellationToken,
    ) {
        let ends = |out: &String| out.len() >= most || stop.is_cancelled();
        match &self.codes {
            Codes::OneByte(signs) => {
                for &code in bytes {
                    if ends(out) {
                        return;
                    }
                    add(out, signs[usize::from(code)].as_deref());
                }
            }
            Codes::Table { table, .. } => {
                for code in self.split(bytes) {
                    if ends(out) {
                        return;
                    }
                    let sign = cmap::code(code).and_then(|code| table.get(code));
                    add(out, sign.as_deref());
                }
            }
            Codes::Utf16 => {
                let units = bytes.chunks(2).map(|unit| match unit {
                    [high, low] => u16::from_be_bytes([*high, *low]),
                    _ => UNKNOWN as u16,
                });
                for sign in char::decode_utf16(units) {
                    if ends(out) {
                        return;
                    }
                    let sign = sign.ok().map(String::from);
                    add(out, sign.as_deref());
                }
            }
            Codes::Unknown if bytes.is_empty() => {}
            Codes::Unknown => add(out, None),
        }
    }

    /// The codes of a string, for its text and for its width.
    fn split<'b>(&'b self, bytes: &'b [u8]) -> impl Iterator<Item = &'b [u8]> {
        let mut rest = bytes;
        std::iter::from_fn(move || {
            if rest.is_empty() {
                return None;
            }
            let length = match &self.codes {
                Codes::OneByte(_) => 1,
                Codes::Table {
                    table,
                    two_bytes: false,
                } => table.code_length(rest),
                Codes::Table { .. } | Codes::Utf16 | Codes::Unknown => 2,
            };
            let (code, after) = rest.split_at(length.min(rest.len()));
            rest = after;
            Some(code)
        })
    }

    /// Until the `stop`, like [`Font::decode`].
    pub(super) fn room(&self, bytes: &[u8], stop: &CancellationToken) -> Room {
        let mut room = Room {
            width: 0.0,
            glyphs: 0,
            spaces: 0,
        };
        for code in self.split(bytes) {
            if stop.is_cancelled() {
                break;
            }
            room.width += self.width(code) / 1000.0;
            room.glyphs += 1;
            room.spaces += usize::from(code == b" ");
        }
        room
    }

    /// The widths are kept by codes of at most two bytes.
    fn width(&self, code: &[u8]) -> f32 {
        let known = cmap::code(code).and_then(|(_, code)| {
            let code = u16::try_from(code).ok()?;
            let (_, &(last, width)) = self.widths.range(..=code).next_back()?;
            (code <= last).then_some(width)
        });
        known.unwrap_or(self.usual)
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
    fn read_wide(&mut self, doc: &Document, dict: &Dictionary, stop: &CancellationToken) {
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
        let list = list.iter().take_while(|_| !stop.is_cancelled());
        let mut rest = list.filter_map(|o| doc.dereference(o).ok());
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

#[cfg(test)]
mod tests {
    use lopdf::{Stream, dictionary};

    use super::*;

    fn font(kind: &str, table: &str) -> Font {
        let mut doc = Document::new();
        let table = Stream::new(dictionary! {}, table.as_bytes().to_vec());
        let table = doc.add_object(table);
        let dict = dictionary! { "Subtype" => kind, "ToUnicode" => table };
        Font::new(&doc, &dict, &CancellationToken::new())
    }

    /// The text and the width have the same codes: one-byte, two-byte, one byte left over.
    #[test]
    fn the_width_is_that_of_the_codes_of_the_text() {
        let table = "begincodespacerange <00> <7F> <8000> <FFFF> endcodespacerange \
             beginbfchar <41> <0041> <20> <0020> <8041> <0042> endbfchar";
        let go = CancellationToken::new();
        let font = font("Type0", table);
        for (bytes, shown, glyphs, spaces) in [
            (b"AA A".as_slice(), "AA A", 4, 1),
            (b"A\x80\x41 ", "AB ", 3, 1),
            (b"A\x80", "A\u{FFFD}", 2, 0),
        ] {
            let mut text = String::new();
            font.decode(bytes, &mut text, 100, &go);
            let room = font.room(bytes, &go);
            assert_eq!((text.as_str(), room.glyphs), (shown, glyphs), "{bytes:?}");
            assert_eq!((room.width, room.spaces), (glyphs as f32, spaces));
        }
    }

    /// What a string of a million codes gives when the reading is stopped before it.
    #[test]
    fn a_long_string_is_not_read_after_the_stop() {
        let bytes = vec![1; 1_000_000];
        let (go, stop) = (CancellationToken::new(), CancellationToken::new());
        stop.cancel();
        let table = "beginbfchar <01> <0041> <0101> <0041> endbfchar";
        for font in [font("Type0", table), font("Type1", table)] {
            let mut text = String::new();
            font.decode(&bytes, &mut text, 100, &go);
            assert_eq!(text.len(), 100);
            assert!(font.room(&bytes, &go).glyphs >= 500_000);
            text.clear();
            font.decode(&bytes, &mut text, 100, &stop);
            assert_eq!(text, "");
            assert_eq!(font.room(&bytes, &stop).glyphs, 0);
        }
    }

    #[test]
    fn one_entry_for_every_code_does_not_make_a_big_font() {
        let text = "0041".repeat(256);
        let table = format!("beginbfrange <00> <FF> <{text}> endbfrange");
        let size = font("Type1", &table).size();
        assert!((65_536..300_000).contains(&size), "{size}");
    }

    #[test]
    fn the_kept_fonts_have_a_largest_size_and_number() {
        let font = Rc::new(font("Type0", ""));
        let dicts = vec![Dictionary::new(); MAX_FONTS + 1];
        let mut fonts = Fonts::default();
        for (dict, kept) in dicts.iter().zip([1, 2, 1]) {
            fonts.keep(dict, &font, 30 << 20);
            assert_eq!((fonts.kept.len(), fonts.size), (kept, kept * (30 << 20)));
        }
        let mut fonts = Fonts::default();
        for dict in &dicts {
            fonts.keep(dict, &font, 1);
        }
        assert_eq!(fonts.kept.len(), 1);
    }
}
