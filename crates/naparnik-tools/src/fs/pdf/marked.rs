//! `/ActualText`: what a marked part of a drawing says, when its signs show it in another way (a
//! sign for several letters, a hyphen that only breaks a word). It is as little to be trusted as
//! the rest of the file: one that cannot be used is left out, and the signs are read.

use lopdf::content::Operation;
use lopdf::{Dictionary, Document, Object, decode_text_string};

use super::cmap;
use super::page::named;

/// The longest replacement text in the file: more than a page has.
const MAX_BYTES: usize = 64 * 1024;

/// The replacement text of the part that a `BDC` begins, as it stands in the file: `BDC` has a list
/// of properties or the name of one in the resources.
pub(super) fn actual_text<'a>(
    doc: &'a Document,
    resources: Option<&'a Dictionary>,
    operation: &'a Operation,
) -> Option<&'a Object> {
    let list = match operation.operands.last()? {
        Object::Dictionary(list) => list,
        name => named(doc, resources, b"Properties", Some(name))?
            .as_dict()
            .ok()?,
    };
    let text = list.get_deref(b"ActualText", doc).ok()?;
    (size(text) <= MAX_BYTES).then_some(text)
}

pub(super) fn size(text: &Object) -> usize {
    text.as_str().map_or(0, <[u8]>::len)
}

/// `None`: it is no string, or not all of its characters are known.
pub(super) fn decoded(text: &Object) -> Option<String> {
    let bytes = text.as_str().ok()?;
    let known = decode_text_string(text).ok()?;
    // Without a mark of Unicode each byte is a character, and the library leaves out a byte that is
    // none.
    let unicode = bytes.starts_with(b"\xFE\xFF") || bytes.starts_with(b"\xEF\xBB\xBF");
    let whole = unicode || known.chars().count() == bytes.len();
    (whole && cmap::is_text(&known)).then_some(known)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_known_as_a_whole_or_not_at_all() {
        for (bytes, text) in [
            (b"office".as_slice(), Some("office")),
            (b"", Some("")),
            (b"\xFE\xFF\x04\x16\0\t\0f", Some("Ж\tf")),
            (b"\xEF\xBB\xBF\xD0\x96", Some("Ж")),
            (b"\x80 \xA0", Some("\u{2022} \u{20AC}")),
            // No characters: a byte without one, half of a pair, a control character, the sign of
            // an unknown one, bytes that are no UTF-8.
            (b"a\x01b", None),
            (b"a\x9Fb", None),
            (b"\xFE\xFF\xD8\x00", None),
            (b"\xFE\xFF\0\x1B", None),
            (b"\xFE\xFF\xFF\xFD", None),
            (b"\xEF\xBB\xBF\xFF", None),
        ] {
            let string = Object::string_literal(bytes);
            assert_eq!(decoded(&string).as_deref(), text, "{bytes:?}");
        }
        assert_eq!(decoded(&Object::Integer(1)), None);
    }
}
