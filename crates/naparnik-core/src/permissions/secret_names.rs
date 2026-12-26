//! Secret file names: the same list for the file tools and the command sandbox.

use crate::names::protected_key;

/// One form of a secret file name, compared case-insensitively (the text is lowercase).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretName {
    /// The whole name (`.env`).
    Exact(&'static str),
    /// The beginning of the name (`.env.`, `id_rsa`).
    Prefix(&'static str),
    /// The end of the name (`.pem`).
    Suffix(&'static str),
}

impl SecretName {
    /// `name` (any case) has this form.
    pub fn matches(self, name: &str) -> bool {
        matches_any(&[self], name)
    }

    fn matches_key(self, name: &str) -> bool {
        match self {
            Self::Exact(text) => name == text,
            Self::Prefix(text) => name.starts_with(text),
            Self::Suffix(text) => name.ends_with(text),
        }
    }
}

/// The secret file names of [`is_secret_name`], as data: the command sandbox turns them into
/// its own rules (`crate::sandbox`), so the file tools and the sandbox deny the same names.
pub const SECRET_NAMES: &[SecretName] = &[
    SecretName::Exact(".env"),
    SecretName::Prefix(".env."),
    SecretName::Suffix(".pem"),
    SecretName::Suffix(".key"),
    SecretName::Prefix("id_rsa"),
    SecretName::Prefix("id_ed25519"),
];

/// File names that are never read or written: `.env`, `.env.*`, `*.pem`, `*.key`, `id_rsa*`,
/// `id_ed25519*` (case-insensitive; [`SECRET_NAMES`]). Directory walkers (grep, glob) should skip
/// such files.
pub fn is_secret_name(name: &str) -> bool {
    matches_any(SECRET_NAMES, name)
}

fn matches_any(forms: &[SecretName], name: &str) -> bool {
    let matches = |key: &str| forms.iter().any(|form| form.matches_key(key));
    // A colon can also be part of a Unix name with a protected suffix.
    matches(&protected_key(name)) || (name.contains(':') && matches(&crate::names::file_key(name)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_share_the_key_and_keep_literal_suffixes() {
        for (form, spelling) in [
            (SecretName::Exact(".env"), ".E\u{200d}NV. "),
            (SecretName::Prefix(".env."), ".EN\u{feff}V.local"),
            (SecretName::Prefix("id_rsa"), "id_r\u{17f}a.pub"),
            (SecretName::Suffix(".key"), "a.\u{212a}ey:stream"),
            (SecretName::Suffix(".pem"), "report:copy.PEM"),
        ] {
            assert!(form.matches(spelling), "{spelling}");
            assert!(is_secret_name(spelling), "{spelling}");
        }
        for name in [
            ".environment",
            "env~draft",
            "test.key.bak",
            ".envy",
            "my_id_rsa",
        ] {
            assert!(!is_secret_name(name), "{name}");
        }
    }
}
