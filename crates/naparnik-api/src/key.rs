//! The API key newtype: it never prints and is not serializable.

use std::fmt;

use crate::text;

/// Why a string cannot be used as an API key. The message never contains the key itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyError {
    /// Nothing left after trimming and removing the `Bearer ` prefix.
    #[error("{}", text::KEY_EMPTY)]
    Empty,
    /// The key contains characters that cannot go into an HTTP header.
    #[error("{}", text::KEY_INVALID_CHARS)]
    InvalidCharacters,
}

/// The Naparnik API key.
///
/// `Debug` and `Display` print `***`; there is no `Serialize`. The only way to read the value is
/// [`ApiKey::expose_secret`], used when building the `Authorization` header.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// Normalises a key as typed or stored: trims whitespace (including a trailing newline) and
    /// strips a leading `Bearer ` (any case). Only visible ASCII is accepted.
    pub fn parse(raw: &str) -> Result<Self, KeyError> {
        let key = strip_bearer(raw.trim()).trim();
        if key.is_empty() {
            return Err(KeyError::Empty);
        }
        if !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(KeyError::InvalidCharacters);
        }
        Ok(Self(key.to_owned()))
    }

    /// The raw key, for the `Authorization` header only. Never log or print it.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }
}

/// Removes a leading `Bearer` word (any case) followed by whitespace or the end of the input.
fn strip_bearer(s: &str) -> &str {
    const PREFIX: &str = "bearer";
    match (s.get(..PREFIX.len()), s.get(PREFIX.len()..)) {
        (Some(head), Some(rest))
            if head.eq_ignore_ascii_case(PREFIX)
                && (rest.is_empty() || rest.starts_with(char::is_whitespace)) =>
        {
            rest
        }
        _ => s,
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(***)")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("***")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_strips_bearer_prefix() {
        assert_eq!(
            ApiKey::parse("  abc123\n").unwrap().expose_secret(),
            "abc123"
        );
        assert_eq!(
            ApiKey::parse("Bearer abc123").unwrap().expose_secret(),
            "abc123"
        );
        assert_eq!(
            ApiKey::parse("bearer   abc123 \r\n")
                .unwrap()
                .expose_secret(),
            "abc123"
        );
        assert_eq!(ApiKey::parse("BEARER abc").unwrap().expose_secret(), "abc");
        // Only the prefix is removed, not a "Bearer" that is part of the key.
        assert_eq!(
            ApiKey::parse("Bearerabc").unwrap().expose_secret(),
            "Bearerabc"
        );
    }

    #[test]
    fn rejects_empty_and_bad_characters() {
        assert_eq!(ApiKey::parse("   \n"), Err(KeyError::Empty));
        assert_eq!(ApiKey::parse("Bearer   "), Err(KeyError::Empty));
        assert_eq!(ApiKey::parse("ab cd"), Err(KeyError::InvalidCharacters));
        assert_eq!(ApiKey::parse("ключ"), Err(KeyError::InvalidCharacters));
        assert_eq!(ApiKey::parse("ab\tcd"), Err(KeyError::InvalidCharacters));
    }

    #[test]
    fn debug_and_display_hide_the_key() {
        let key = ApiKey::parse("sk-very-secret-value").unwrap();
        assert_eq!(format!("{key}"), "***");
        assert_eq!(format!("{key:?}"), "ApiKey(***)");
        assert!(!format!("{:?}", Some(&key)).contains("secret"));
    }

    #[test]
    fn errors_do_not_contain_the_input() {
        let msg = ApiKey::parse("bad key-with-secret")
            .unwrap_err()
            .to_string();
        assert!(!msg.contains("secret"));
    }
}
