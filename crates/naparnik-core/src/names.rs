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
    let seen: String = name.chars().filter(|c| !HFS_IGNORED.contains(c)).collect();
    // First down, or `ẞ`, which is a capital already, would not become `SS`.
    let folded = nfc(&seen).to_lowercase().to_uppercase().to_lowercase();
    nfc(&folded)
}

/// Code points omitted by HFS+ and Git's HFS name comparison.
pub(crate) const HFS_IGNORED: &[char] = &[
    '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}',
    '\u{202e}', '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}', '\u{feff}',
];

pub(crate) const SHORT_NAMES: &[(&str, &str)] = &[
    ("git~1", ".git"),
    ("naparn~1", ".naparnik"),
    ("workma~1", ".workmate"),
    ("settin~1.tom", "settings_naparnik.toml"),
    ("env~1", ".env"),
    ("id_ed2~1", "id_ed25519"),
];

/// A single component for denial and confirmation rules. Keep the original path for file access,
/// root membership and grants. Use the base file of a stream and include common DOS short names.
pub fn protected_key(name: &str) -> Cow<'_, str> {
    let base = name.split_once(':').map_or(name, |(file, _)| file);
    let key = if base.is_ascii() {
        let base = base.trim_end_matches(['.', ' ']);
        if base.bytes().any(|b| b.is_ascii_uppercase()) {
            Cow::Owned(base.to_ascii_lowercase())
        } else {
            Cow::Borrowed(base)
        }
    } else {
        let mut key = file_key(base);
        key.truncate(key.trim_end_matches(['.', ' ']).len());
        Cow::Owned(key)
    };
    if key.contains('~') {
        for &(short, long) in SHORT_NAMES {
            if key == short {
                return Cow::Borrowed(long);
            }
            if matches!(long, ".env" | "id_ed25519")
                && let Some(ext) = key.strip_prefix(short).and_then(|s| s.strip_prefix('.'))
                && (1..=3).contains(&ext.len())
                && !ext.contains('.')
            {
                return Cow::Owned(format!("{long}.{ext}"));
            }
        }
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_components_have_portable_keys() {
        for name in [
            ".naparnik",
            ".workmate",
            "settings_naparnik.toml",
            ".git",
            "head",
            ".env",
            ".env.local",
            "server.pem",
            "server.key",
            "id_rsa",
            "id_ed25519",
        ]
        .into_iter()
        .chain(
            crate::sandbox::git::GIT_WRITE_DENY
                .iter()
                .flat_map(|s| s.split('/')),
        )
        .chain(crate::sandbox::git::GIT_KEEP_DIRS.iter().copied())
        {
            for spelling in [
                name.to_owned(),
                name.to_ascii_uppercase(),
                name.replace('k', "\u{212a}").replace('s', "\u{17f}"),
                name.replace("fi", "\u{fb01}"),
                format!("\u{200c}{name}\u{feff}"),
                format!("{name}."),
                format!("{name} . "),
                format!("{name}::$DATA"),
            ] {
                assert_eq!(protected_key(&spelling), name, "{spelling:?}");
            }
        }
        for (short, long) in [
            ("Git~1", ".git"),
            ("GIT~1. :stream", ".git"),
            ("NAPARN~1", ".naparnik"),
            ("WORKMA~1", ".workmate"),
            ("SETTIN~1.TOM", "settings_naparnik.toml"),
            ("ENV~1", ".env"),
            ("ENV~1.LOC", ".env.loc"),
            ("ID_ED2~1", "id_ed25519"),
            ("ID_ED2~1.PUB", "id_ed25519.pub"),
        ] {
            assert_eq!(protected_key(short), long, "{short}");
        }
        for (ordinary, protected) in [
            (".github", ".git"),
            ("git~10", ".git"),
            (".wor\u{ff4b}mate", ".workmate"),
            (".env\u{301}", ".env"),
            (".g\u{200b}it", ".git"),
            ("settings_naparnik.toml.bak", "settings_naparnik.toml"),
        ] {
            assert_ne!(protected_key(ordinary), protected, "{ordinary}");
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
