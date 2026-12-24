//! The values of a server that no text shows: expanded `${VAR}` references, whole `env` and header
//! values, the tokens of a sign-in.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::line::line;
use crate::stderr;

/// Values shorter than this are not masked in error texts: masking `"1"` would garble every number.
/// In the end of stderr some shorter ones are ([`stderr::is_short_secret`]).
pub(crate) const MIN_SECRET_CHARS: usize = 6;

/// Longest first, so that a whole value goes before the variable inside it. The clones share it.
#[derive(Clone, Default)]
pub(crate) struct Secrets(Arc<Mutex<Vec<String>>>);

impl Secrets {
    pub(crate) fn list(&self) -> MutexGuard<'_, Vec<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Masks each of `values` from now on (those of at least [`MIN_SECRET_CHARS`] characters; the
    /// short ones of [`stderr::is_short_secret`] only in the end of stderr).
    pub(crate) fn remember(&self, values: Vec<String>) {
        let mut secrets = self.list();
        for value in values {
            let masked =
                value.chars().count() >= MIN_SECRET_CHARS || stderr::is_short_secret(&value);
            if masked && !secrets.contains(&value) {
                secrets.push(value);
            }
        }
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    }

    /// `message` with every remembered value replaced by `***`.
    pub(crate) fn redact(&self, message: &str) -> String {
        let mut out = message.to_owned();
        for secret in self.list().iter().filter(|s| !stderr::is_short_secret(s)) {
            out = out.replace(secret.as_str(), "***");
        }
        out
    }

    /// `text` that a server wrote, for the screen or the model: masked, then one line of at most `max`
    /// characters ([`line`]). Every error text of a server goes through here.
    pub(crate) fn said(&self, text: &str, max: usize) -> String {
        line(&self.redact(text), max)
    }
}
