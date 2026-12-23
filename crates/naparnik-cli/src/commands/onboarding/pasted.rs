//! A key pasted where a choice was asked: offered to be saved, never printed.

use std::io;

use naparnik_api::ApiKey;

use super::Choice;

mod text;

/// A shorter word is a command, an answer or a typo, not a key.
const MIN_KEY_CHARS: usize = 16;

/// For a line that answers no choice: when it looks like a key, asks whether to save it.
pub(super) fn offer(
    typed: &str,
    read: &mut impl FnMut() -> io::Result<Option<String>>,
    emit: &mut impl FnMut(&str),
) -> io::Result<Choice> {
    let Some(key) = looks_like_key(typed) else {
        return Ok(Choice::Again);
    };
    emit(text::KEY_PASTED);
    Ok(match read()? {
        None => Choice::Leave,
        Some(answer) if answer == "1" => Choice::Login(Some(key)),
        Some(_) => Choice::Again,
    })
}

/// One long word a key can be made of, that is not a command or an address.
fn looks_like_key(typed: &str) -> Option<ApiKey> {
    let key = ApiKey::parse(typed).ok()?;
    let value = key.expose_secret();
    let long = value.len() >= MIN_KEY_CHARS;
    (long && !value.starts_with('/') && !value.contains("://")).then_some(key)
}
