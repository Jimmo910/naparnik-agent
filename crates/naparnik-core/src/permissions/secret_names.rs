//! Secret file names: the same list for the file tools and the command sandbox.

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
        let name = name.to_lowercase();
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
    SECRET_NAMES.iter().any(|form| form.matches(name))
}
