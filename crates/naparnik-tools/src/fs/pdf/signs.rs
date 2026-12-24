//! The characters behind the one-byte codes of a font. The library reads a font it does not
//! understand as if its codes were Latin letters; here a code without a known character stays
//! unknown, and the other codes of the font are still read.

use std::iter::Peekable;

use lopdf::{Dictionary, Document, Encoding, Object, Stream, dictionary};
use tokio_util::sync::CancellationToken;

use super::cmap::{CharMap, Token, Tokens};
use super::font::{is_kind, name};

/// By code; `None`: the file does not say which character it is.
pub(super) type Signs = Vec<Option<String>>;

/// The encodings the format knows by name.
const ENCODINGS: [&[u8]; 4] = [
    STANDARD,
    b"WinAnsiEncoding",
    b"MacRomanEncoding",
    b"MacExpertEncoding",
];
const STANDARD: &[u8] = b"StandardEncoding";

/// The program of one font unpacks to at most this.
const MAX_FONT_BYTES: usize = 1024 * 1024;
/// Most entries of a list that renames codes (one number and one name for each code), and most
/// changes of the encoding in the program of a font. The codes changed after that are unknown.
const MAX_CHANGES: usize = 1024;
/// The longest name of a sign that is looked at.
const MAX_NAME: usize = 100;
/// The flag of a font with signs of its own instead of Latin letters.
const SYMBOLIC: i64 = 4;

/// The signs of the font `dict`: from its table of characters, else from its encoding. After the
/// `stop` the lists of the file are not read on.
pub(super) fn of(
    doc: &Document,
    dict: &Dictionary,
    table: Option<&CharMap>,
    stop: &CancellationToken,
) -> Signs {
    let mut signs = encoded(doc, dict, stop);
    if let Some(table) = table {
        for (code, sign) in (0..).zip(&mut signs) {
            // Many programs write the one-byte codes of these fonts with two bytes in the table.
            if let Some(known) = table.get((1, code)).or_else(|| table.get((2, code))) {
                *sign = Some(known);
            }
        }
    }
    signs
}

/// About how many bytes of memory they take.
pub(super) fn size(signs: &Signs) -> usize {
    let texts = signs.iter().flatten().map(String::len);
    size_of_val(signs.as_slice()) + texts.sum::<usize>()
}

/// The name of the font, without its end when it is too long for a name.
pub(super) fn base_font(dict: &Dictionary) -> &[u8] {
    let base = name(dict, b"BaseFont").unwrap_or_default();
    &base[..base.len().min(MAX_NAME)]
}

fn unknown() -> Signs {
    vec![None; 256]
}

fn encoded(doc: &Document, dict: &Dictionary, stop: &CancellationToken) -> Signs {
    match dict.get_deref(b"Encoding", doc) {
        Ok(Object::Name(encoding)) => named(doc, encoding),
        Ok(Object::Dictionary(encoding)) => {
            let base = encoding.get_deref(b"BaseEncoding", doc);
            let mut signs = match base.and_then(Object::as_name) {
                Ok(base) => named(doc, base),
                Err(_) => built_in(doc, dict, stop),
            };
            let changes = encoding.get_deref(b"Differences", doc);
            if let Ok(changes) = changes.and_then(Object::as_array) {
                change(doc, &mut signs, changes, stop);
            }
            signs
        }
        _ => built_in(doc, dict, stop),
    }
}

/// The signs of an encoding of the format.
fn named(doc: &Document, encoding: &[u8]) -> Signs {
    if !ENCODINGS.contains(&encoding) {
        return unknown();
    }
    let font = dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "Encoding" => Object::Name(encoding.to_vec()),
    };
    let Ok(encoding) = font.get_font_encoding(doc) else {
        return unknown();
    };
    let sign = |code| {
        let sign = encoding.bytes_to_string(&[code]).ok();
        let sign = sign.filter(|sign| !sign.is_empty());
        // Line ends and tabs in a string show nothing.
        sign.or_else(|| matches!(code, b'\t' | b'\n' | b'\r').then(String::new))
    };
    (0..=u8::MAX).map(sign).collect()
}

/// `/Differences`: `code /name /name ...`, the names for the codes from this one on.
fn change(doc: &Document, signs: &mut Signs, changes: &[Object], stop: &CancellationToken) {
    if changes.len() > MAX_CHANGES {
        // The rest is not read, so any of the codes may have another sign.
        signs.fill(None);
        return;
    }
    let mut code = 0;
    for change in changes {
        if stop.is_cancelled() {
            return;
        }
        match doc.dereference(change) {
            Ok((_, Object::Integer(at))) => code = usize::try_from(*at).unwrap_or(usize::MAX),
            Ok((_, Object::Name(name))) => {
                if let Some(sign) = signs.get_mut(code) {
                    *sign = glyph(doc, name);
                }
                code = code.saturating_add(1);
            }
            _ => {}
        }
    }
}

/// The signs of a font that names no encoding: those of its program, which can be read only in
/// the oldest format of fonts; a font that is not in the file is one with Latin letters, unless it
/// is known not to be.
fn built_in(doc: &Document, dict: &Dictionary, stop: &CancellationToken) -> Signs {
    let descriptor = dict.get_deref(b"FontDescriptor", doc);
    let descriptor = descriptor.and_then(Object::as_dict).ok();
    let part = |key: &[u8]| descriptor?.get_deref(key, doc).ok();
    if let Some(program) = part(b"FontFile").and_then(|program| program.as_stream().ok()) {
        return of_program(doc, program, stop);
    }
    let flags = part(b"Flags").and_then(|flags| flags.as_i64().ok());
    let latin = !is_kind(dict, b"Type3")
        && part(b"FontFile2").is_none()
        && part(b"FontFile3").is_none()
        && flags.unwrap_or(0) & SYMBOLIC == 0
        && !has_own_signs(base_font(dict));
    if latin {
        named(doc, STANDARD)
    } else {
        unknown()
    }
}

fn has_own_signs(font: &[u8]) -> bool {
    [b"Symbol".as_slice(), b"Dingbats", b"Wingdings", b"Webdings"]
        .iter()
        .any(|own| has(font, own))
}

/// `part` is in `text`, in capital letters or not.
fn has(text: &[u8], part: &[u8]) -> bool {
    text.windows(part.len())
        .any(|at| at.eq_ignore_ascii_case(part))
}

/// The encoding in the readable part of a Type 1 font: `/Encoding StandardEncoding def`, a copy of
/// it (`256 array copy` or `dup length array copy`) with changes (`dup 65 /B put ... def`) or
/// `/Encoding 256 array ... dup 65 /A put ... def`.
fn of_program(doc: &Document, program: &Stream, stop: &CancellationToken) -> Signs {
    let Ok(program) = program.get_plain_content_with_limit(MAX_FONT_BYTES) else {
        return unknown();
    };
    let mut words = Tokens::new(&program, stop).peekable();
    let start = words.find(|word| matches!(word, Token::Word(b"/Encoding" | b"eexec")));
    if start != Some(Token::Word(b"/Encoding")) {
        return unknown();
    }
    let standard = words.next_if_eq(&Token::Word(STANDARD)).is_some();
    let mut signs = if standard {
        named(doc, STANDARD)
    } else {
        unknown()
    };
    let whole = put_all(doc, &mut signs, words);
    // A code that no change names has its standard letter only when every change is known.
    if standard && !whole {
        return unknown();
    }
    signs
}

/// The words that change nothing by themselves in the definition of an encoding.
const PLAIN_WORDS: [&[u8]; 7] = [
    b"array",
    b"copy",
    b"put",
    b"readonly",
    b"executeonly",
    b"noaccess",
    b"exch",
];

/// Carries out the changes `dup 65 /A put` up to the `def`; `false`: there is something else that
/// may change the encoding, or no end.
fn put_all(doc: &Document, signs: &mut Signs, mut words: Peekable<Tokens<'_>>) -> bool {
    let (mut whole, mut left) = (true, MAX_CHANGES);
    while let Some(word) = words.next() {
        whole &= match word {
            Token::Word(b"def") => return whole,
            Token::Word(b"eexec") => return false,
            Token::Word(b"dup") => is_copied(&mut words).unwrap_or_else(|| {
                let known = left > 0;
                left = left.saturating_sub(1);
                put(doc, signs, &mut words, known)
            }),
            Token::Word(word) => PLAIN_WORDS.contains(&word) || whole_number(word).is_some(),
            _ => false,
        };
    }
    false
}

/// Whether a `dup` begins a copy of the encoding, `dup length array copy`; `None`: it begins a
/// change.
fn is_copied(words: &mut Peekable<Tokens<'_>>) -> Option<bool> {
    words.next_if_eq(&Token::Word(b"length"))?;
    let mut goes_on = |word: &'static [u8]| words.next_if_eq(&Token::Word(word)).is_some();
    Some(goes_on(b"array") && goes_on(b"copy"))
}

/// Gives a code its sign by the name, or none if the names are not looked up any more (`known` is
/// `false`). The result `false`: these words are not a code and the name of its sign.
fn put(doc: &Document, signs: &mut Signs, words: &mut Peekable<Tokens<'_>>, known: bool) -> bool {
    let (code, name) = (words.next(), words.next());
    let (Some(Token::Word(code)), Some(Token::Word([b'/', name @ ..]))) = (code, name) else {
        return false;
    };
    let Some(sign) = whole_number(code).and_then(|code| signs.get_mut(code)) else {
        return false;
    };
    *sign = if known { glyph(doc, name) } else { None };
    true
}

/// `65`, or `8#101` with the base before the digits.
fn whole_number(word: &[u8]) -> Option<usize> {
    let word = std::str::from_utf8(word).ok()?;
    match word.split_once('#') {
        Some((base, digits)) => {
            let base = base.parse::<u32>().ok();
            let base = base.filter(|base| (2..=36).contains(base))?;
            usize::from_str_radix(digits, base).ok()
        }
        None => word.parse().ok(),
    }
}

/// The characters a sign with this name shows. A name means something only by the lists of the
/// format: `g12` and the like, which subsets of fonts use, say nothing.
fn glyph(doc: &Document, name: &[u8]) -> Option<String> {
    let name = std::str::from_utf8(name).ok()?;
    if name.len() > MAX_NAME {
        return None;
    }
    // `a.small` is an "a" too; `.notdef` is no sign.
    let name = name.split('.').next().filter(|name| !name.is_empty())?;
    let one = |name: &str| listed(doc, name).or_else(|| numbered(name));
    one(name).or_else(|| name.split('_').map(one).collect())
}

/// By the list of names in the library, which it shows only through a font. Most of it is the
/// Adobe Glyph List, whose licence is among the notices of a release.
fn listed(doc: &Document, name: &str) -> Option<String> {
    let name = Object::Name(name.as_bytes().to_vec());
    let font = dictionary! {
        "Type" => "Font",
        "Subtype" => "Type1",
        "Encoding" => Object::Dictionary(dictionary! {
            "Differences" => Object::Array(vec![Object::Integer(0), name]),
        }),
    };
    match font.get_font_encoding(doc) {
        Ok(encoding @ Encoding::Differences(_)) => encoding.bytes_to_string(&[0]).ok(),
        _ => None,
    }
}

/// `uni04100411` and `u1F600`.
fn numbered(name: &str) -> Option<String> {
    let sign = |digits: &str| char::from_u32(u32::from_str_radix(digits, 16).ok()?);
    let digits = name.strip_prefix('u')?;
    let hex = |digits: &str| digits.bytes().all(|b| b.is_ascii_hexdigit());
    match digits.strip_prefix("ni") {
        Some(four) if hex(four) && !four.is_empty() && four.len().is_multiple_of(4) => (0..four
            .len())
            .step_by(4)
            .map(|at| sign(&four[at..at + 4]))
            .collect(),
        None if hex(digits) && (4..=6).contains(&digits.len()) => sign(digits).map(String::from),
        _ => None,
    }
}

/// How wide a character is, in thousandths of the font size, when the font does not say it: as
/// in the fonts every reader has, which may come without widths.
pub(super) fn usual_width(font: &[u8], sign: Option<&str>) -> f32 {
    if has(font, b"Courier") || has(font, b"Mono") {
        return 600.0;
    }
    let widths = if has(font, b"Times") {
        &TIMES
    } else {
        &HELVETICA
    };
    let at = sign
        .and_then(|sign| u32::from(sign.chars().next()?).checked_sub(u32::from(' ')))
        .and_then(|at| usize::try_from(at).ok());
    let width = at.and_then(|at| widths.get(at)).copied();
    f32::from(width.unwrap_or(500))
}

/// The widths of the characters from the space to `~`: those (`WX`) of `Helvetica.afm` and
/// `Times-Roman.afm`, which Adobe published for the standard fonts of PDF. Their notice is among
/// the notices of a release.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
const TIMES: [u16; 95] = [
    250, 333, 408, 500, 500, 833, 778, 180, 333, 333, 500, 564, 250, 333, 250, 278, 500, 500, 500,
    500, 500, 500, 500, 500, 500, 500, 278, 278, 564, 564, 564, 444, 921, 722, 667, 667, 722, 611,
    556, 722, 722, 333, 389, 722, 611, 889, 722, 722, 556, 722, 667, 556, 611, 722, 722, 944, 722,
    722, 611, 333, 278, 333, 469, 500, 333, 444, 500, 444, 500, 444, 333, 500, 500, 278, 278, 500,
    278, 778, 500, 500, 500, 500, 333, 389, 278, 500, 500, 722, 500, 500, 444, 480, 200, 480, 541,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_means_something_or_nothing() {
        let doc = Document::new();
        for (name, sign) in [
            ("A", Some("A")),
            ("afii10017", Some("А")),
            ("uni04100411", Some("АБ")),
            ("u0410", Some("А")),
            ("a.small", Some("a")),
            ("s_t", Some("st")),
            ("fi", Some("\u{FB01}")),
            (".notdef", None),
            ("g12", None),
            ("uni041", None),
            ("s_g12", None),
            ("", None),
        ] {
            assert_eq!(glyph(&doc, name.as_bytes()).as_deref(), sign, "{name}");
        }
    }

    /// The signs of the codes 65 and 66 by the program of a font.
    fn program(program: &str) -> [Option<String>; 2] {
        let program = Stream::new(dictionary! {}, program.as_bytes().to_vec());
        let signs = of_program(&Document::new(), &program, &CancellationToken::new());
        [signs[65].clone(), signs[66].clone()]
    }

    #[test]
    fn a_program_may_change_the_standard_encoding() {
        const COPY: &str = "/Encoding StandardEncoding 256 array copy";
        let known = |a: &str, b: &str| [Some(a.to_owned()), Some(b.to_owned())];
        assert_eq!(program("/Encoding StandardEncoding def"), known("A", "B"));
        for change in ["dup 65 /Z put", "dup 8#101 /Z put", "dup 16#41/Z put"] {
            let whole = format!("{COPY} {change} readonly def dup 66 /Y put");
            assert_eq!(program(&whole), known("Z", "B"), "{change}");
        }
        assert_eq!(
            program(&format!("{COPY} dup 65 /g12 put def")),
            [None, Some("B".to_owned())]
        );
        // A copy as long as the encoding itself.
        for (rest, a) in [
            ("dup length array copy readonly def", "A"),
            ("dup length array copy def", "A"),
            ("dup\nlength array\ncopy noaccess def", "A"),
            ("dup length array copy dup 65 /Z put readonly def", "Z"),
        ] {
            let whole = format!("/Encoding StandardEncoding {rest} dup 66 /Y put");
            assert_eq!(program(&whole), known(a, "B"), "{rest}");
        }
        for rest in ["dup length array def", "dup length 65 /Z put def"] {
            let whole = format!("/Encoding StandardEncoding {rest}");
            assert_eq!(program(&whole), [None, None], "{rest}");
        }
        // What the rest of the codes shows is not known.
        for rest in [
            "dup 65 /Z put",
            "dup 65 /Z put eexec",
            "dup 65 3 index put def",
            "dup 99#1 /Z put def",
            "dup 256 /Z put def",
            "0 1 255 {1 index exch /.notdef put} for def",
        ] {
            assert_eq!(program(&format!("{COPY} {rest}")), [None, None], "{rest}");
        }
    }

    #[test]
    fn a_program_has_a_largest_number_of_changes() {
        // After `count` changes of the first code to "Z" one of it to "Y".
        let changed = |start: &str, count: usize| {
            let changes = "dup 65 /Z put ".repeat(count);
            program(&format!("/Encoding {start} {changes} dup 65 /Y put def"))
        };
        let y = Some("Y".to_owned());
        for (start, b) in [
            ("256 array", None),
            ("StandardEncoding 256 array copy", Some("B".to_owned())),
        ] {
            assert_eq!(changed(start, MAX_CHANGES - 1), [y.clone(), b.clone()]);
            // What the code shows now is not looked up, and it is not the old sign.
            for count in [MAX_CHANGES, 50_000] {
                assert_eq!(changed(start, count), [None, b.clone()], "{start} {count}");
            }
        }
        // Names of encodings and arrays in arrays, a megabyte of them.
        let names = "StandardEncoding ".repeat(60_000);
        assert_eq!(program(&format!("/Encoding {names} def")), [None, None]);
        let arrays = "[".repeat(1_000_000);
        assert_eq!(program(&format!("/Encoding {arrays} def")), [None, None]);
    }

    #[test]
    fn a_list_of_changes_that_is_too_long_leaves_no_old_signs() {
        let signs = |count: usize| {
            let to = |name: &[u8]| [Object::Integer(65), Object::Name(name.to_vec())];
            let mut changes: Vec<Object> = (0..count).flat_map(|_| to(b"Z")).collect();
            changes.extend(to(b"Y"));
            let encoding = dictionary! {
                "BaseEncoding" => "WinAnsiEncoding",
                "Differences" => changes,
            };
            let dict = dictionary! { "Encoding" => encoding };
            of(&Document::new(), &dict, None, &CancellationToken::new())[65].clone()
        };
        assert_eq!(signs(MAX_CHANGES / 2 - 1).as_deref(), Some("Y"));
        assert_eq!(signs(MAX_CHANGES / 2), None);
    }

    #[test]
    fn the_lists_are_not_read_after_the_stop() {
        let mut doc = Document::new();
        let program = b"/Encoding 256 array dup 1 /A put def".to_vec();
        let program = doc.add_object(Stream::new(dictionary! {}, program));
        let changes = vec![Object::Integer(2), Object::Name(b"B".to_vec())];
        let dict = dictionary! {
            "FontDescriptor" => dictionary! { "FontFile" => program },
            "Encoding" => dictionary! { "Differences" => changes },
        };
        let stop = CancellationToken::new();
        let known = |stop| of(&doc, &dict, None, stop).into_iter().flatten().count();
        assert_eq!(known(&stop), 2);
        stop.cancel();
        assert_eq!(known(&stop), 0);
    }

    #[test]
    fn a_name_of_a_font_has_a_longest_length() {
        let name = [vec![b'a'; MAX_NAME], b"Courier".to_vec()].concat();
        let dict = dictionary! { "BaseFont" => Object::Name(name) };
        assert_eq!(base_font(&dict), [b'a'; MAX_NAME]);
    }

    #[test]
    fn widths_of_common_fonts() {
        assert_eq!(usual_width(b"Helvetica", Some("l")), 222.0);
        assert_eq!(usual_width(b"Times-Roman", Some("~")), 541.0);
        assert_eq!(usual_width(b"ABCDEF+CourierNew", None), 600.0);
        assert_eq!(usual_width(b"Arial", Some("Ж")), 500.0);
    }
}
