//! Names compared the same way whether they come from a file name or from the keyboard.

use unicode_normalization::UnicodeNormalization as _;

/// `name` in Unicode NFC: a file name stored decomposed (NFD, as some file systems give it back)
/// and the same name typed composed compare equal.
pub fn nfc(name: &str) -> String {
    name.nfc().collect()
}
