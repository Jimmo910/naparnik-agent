//! Names compared the same way whether they come from a file name or from the keyboard.

use std::borrow::Cow;
use unicode_normalization::UnicodeNormalization as _;

/// `name` in Unicode NFC: a file name stored decomposed (NFD, as some file systems give it back)
/// and the same name typed composed compare equal.
pub fn nfc(name: &str) -> String {
    name.nfc().collect()
}

/// What names of commands are compared by, wherever they are looked up or told apart: NFC, lower case.
pub fn key(name: &str) -> String {
    nfc(name).to_lowercase()
}

/// What names of files are compared by where it matters that some file system opens one file for
/// both. APFS takes `ſ` for `s`, `ﬁ` for `fi` and `ẞ` for `ss`; HFS+ does not look at characters that
/// are not seen. Broader than any one file system: equal keys may still be two files.
pub(crate) fn file_key(name: &str) -> String {
    let seen: String = name.chars().filter(|c| !is_unseen(*c)).collect();
    // First down, or `ẞ`, which is a capital already, would not become `SS`.
    let folded = nfc(&seen).to_lowercase().to_uppercase().to_lowercase();
    nfc(&folded)
}

/// HFS+ leaves it out of a comparison.
fn is_unseen(c: char) -> bool {
    matches!(
        c,
        '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}'
    )
}

/// Comparison key for one component of a protected path. File access uses the original path.
pub(crate) fn protected_key(name: &str, windows: bool) -> Cow<'_, str> {
    let base = if windows {
        name.split_once(':').map_or(name, |(file, _)| file)
    } else {
        name
    };
    if !base.is_ascii() {
        let mut key = file_key(base);
        key.truncate(key.trim_end_matches(['.', ' ']).len());
        return Cow::Owned(key);
    }
    let base = base.trim_end_matches(['.', ' ']);
    if base.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(base.to_ascii_lowercase())
    } else {
        Cow::Borrowed(base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_components_have_portable_keys() {
        for (spelling, name) in [
            (".NAPARNI\u{212a}", ".naparnik"),
            (".wor\u{212a}mate", ".workmate"),
            ("\u{17f}ettings_naparnik.toml", "settings_naparnik.toml"),
            (".g\u{200d}it. ", ".git"),
            (".\u{df}h", ".ssh"),
            (".\u{1e9e}h", ".ssh"),
            (".con\u{fb01}g", ".config"),
            ("...", ""),
        ] {
            assert_eq!(protected_key(spelling, false), name);
            assert_eq!(protected_key(spelling, true), name);
        }
        for (ordinary, protected) in [
            (".github", ".git"),
            (".gitignore", ".git"),
            (".environment", ".env"),
            ("test.key.bak", "test.key"),
            ("git~1", ".git"),
            (".g\u{130}t", ".git"),
            (".wor\u{ff4b}mate", ".workmate"),
            (".env\u{301}", ".env"),
        ] {
            assert_ne!(protected_key(ordinary, false), protected, "{ordinary}");
        }
        for suffix in ["::$DATA", ":stream", ":notes.md"] {
            let path = format!("server.key{suffix}");
            assert_eq!(protected_key(&path, true), "server.key");
            assert_eq!(protected_key(&path, false), path.to_ascii_lowercase());
        }
    }

    #[test]
    fn spellings_of_one_file_have_one_key() {
        for (name, other) in [
            ("Configuration.distr", "CONFIGURATION.DISTR"),
            ("Configuration.distr", "Configuration.di\u{17f}tr"),
            ("Configuration.distr", "Configuration.di\u{fb06}r"),
            ("Configuration.distr", "Con\u{fb01}guration.distr"),
            ("Configuration.distr", "Configuration.di\u{200c}str"),
            ("Tasks", "Tas\u{212a}s"),
            ("mass", "ma\u{df}"),
            ("mass", "ma\u{1e9e}"),
            ("Мойка", "МОИ\u{306}КА"),
        ] {
            assert_eq!(file_key(name), file_key(other), "{other}");
        }
        for (name, other) in [("Мойка", "Моика"), ("Ext", "Ехt"), ("a", "a.")] {
            assert_ne!(file_key(name), file_key(other), "{other}");
        }
    }
}
