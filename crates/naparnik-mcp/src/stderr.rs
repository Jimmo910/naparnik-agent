//! The end of a stdio server's stderr, to say why it did not start. The pipe is read all the time,
//! so that a server never blocks on a full one; only the last [`KEPT_BYTES`] are kept, and at most
//! [`KEPT_LINES`] lines of them are shown.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use naparnik_core::config::EnvSource;
use naparnik_core::display::sanitize;
use tokio::io::{AsyncRead, AsyncReadExt as _};
use tokio::task::JoinHandle;

use crate::secrets::MIN_SECRET_CHARS;
use crate::text;

const KEPT_BYTES: usize = 4096;
const KEPT_LINES: usize = 10;
/// A shorter value (`1`, `on`) is never masked.
const MIN_SHORT_CHARS: usize = 3;
/// How long the rest is waited for once the server is killed: a process it started may still hold
/// the pipe.
const REST_WAIT: Duration = Duration::from_millis(500);
/// The proxy variables a server inherits; their addresses may hold a password.
const PROXIES: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "ALL_PROXY",
    "all_proxy",
    "HTTP_PROXY",
    "http_proxy",
];

#[derive(Default)]
struct Ring {
    bytes: Vec<u8>,
    /// The start was dropped.
    cut: bool,
}

impl Ring {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
        let over = self.bytes.len().saturating_sub(KEPT_BYTES);
        if over > 0 {
            self.bytes.drain(..over);
            self.cut = true;
        }
    }
}

/// The reader of one child's stderr.
pub(crate) struct Stderr {
    ring: Arc<Mutex<Ring>>,
    reader: JoinHandle<()>,
}

impl Stderr {
    pub(crate) fn drain(mut pipe: impl AsyncRead + Unpin + Send + 'static) -> Self {
        let ring = Arc::new(Mutex::new(Ring::default()));
        let kept = Arc::clone(&ring);
        let reader = tokio::spawn(async move {
            let mut chunk = [0_u8; 1024];
            while let Ok(read @ 1..) = pipe.read(&mut chunk).await {
                let mut ring = kept.lock().unwrap_or_else(PoisonError::into_inner);
                ring.push(chunk.get(..read).unwrap_or_default());
            }
        });
        Self { ring, reader }
    }

    /// What was kept, once the pipe is at its end or after [`REST_WAIT`], and whether its start
    /// was dropped. The reader goes on if the pipe is still open.
    pub(crate) async fn end(self) -> (String, bool) {
        let _ = tokio::time::timeout(REST_WAIT, self.reader).await;
        let ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        (String::from_utf8_lossy(&ring.bytes).into_owned(), ring.cut)
    }
}

/// What goes under a start error: the last lines of `masked` (the text with every whole secret
/// masked already), control characters escaped; empty without any. `cut`: its start was dropped.
pub(crate) fn shown(masked: &str, cut: bool, secrets: &[String]) -> String {
    let kept = if cut {
        skip_cut_secret(masked, secrets)
    } else {
        masked
    };
    let kept = mask_short(kept, secrets).replace("\r\n", "\n");
    let clean = sanitize(&kept);
    let lines: Vec<&str> = clean.lines().filter(|l| !l.trim().is_empty()).collect();
    let last = &lines[lines.len().saturating_sub(KEPT_LINES)..];
    if last.is_empty() {
        return String::new();
    }
    format!("\n{}\n    {}", text::STDERR_TAIL, last.join("\n    "))
}

/// `text` without the end of a secret at its start: what the cut left of it, which the masking
/// of whole secrets does not see.
fn skip_cut_secret<'a>(text: &'a str, secrets: &[String]) -> &'a str {
    let text = text.trim_start_matches(char::REPLACEMENT_CHARACTER);
    let ends = secrets.iter().flat_map(|secret| {
        let starts = secret.char_indices();
        starts.map(move |(at, _)| &secret[at..])
    });
    let left = ends.filter(|end| text.starts_with(end)).map(str::len).max();
    &text[left.unwrap_or(0)..]
}

/// A value too short to be masked everywhere, masked here where it stands as a word of its own.
/// One of letters alone (`true`, `error`) is a word of any message rather than a secret.
pub(crate) fn is_short_secret(value: &str) -> bool {
    let chars = value.chars().count();
    (MIN_SHORT_CHARS..MIN_SECRET_CHARS).contains(&chars) && !value.chars().all(char::is_alphabetic)
}

fn mask_short(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_owned();
    for secret in secrets.iter().filter(|s| is_short_secret(s)) {
        out = mask_word(&out, secret);
    }
    out
}

/// `text` with `***` for every `word` that is not a part of a longer word or number.
fn mask_word(text: &str, word: &str) -> String {
    let mut out = String::new();
    let mut done = 0;
    for (at, found) in text.match_indices(word) {
        let end = at + found.len();
        let inside = text[..at].ends_with(char::is_alphanumeric)
            || text[end..].starts_with(char::is_alphanumeric);
        if !inside {
            out.push_str(&text[done..at]);
            out.push_str("***");
            done = end;
        }
    }
    out.push_str(&text[done..]);
    out
}

/// The user names and passwords of the proxy addresses in `env`.
pub(crate) fn proxy_secrets(env: &dyn EnvSource) -> Vec<String> {
    let mut secrets = Vec::new();
    for address in PROXIES.iter().filter_map(|name| env.var(name)) {
        let rest = address
            .split_once("://")
            .map_or(&*address, |(_, rest)| rest);
        let Some((user, _)) = rest.rsplit_once('@') else {
            continue;
        };
        secrets.push(user.to_owned());
        secrets.extend(
            user.split_once(':')
                .map(|(_, password)| password.to_owned()),
        );
    }
    secrets
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[tokio::test]
    async fn only_the_end_of_a_long_output_is_kept() {
        let long = std::io::Cursor::new(vec![b'x'; 3 * KEPT_BYTES]);
        let (written, cut) = Stderr::drain(long).end().await;
        assert_eq!((written.len(), cut), (KEPT_BYTES, true));
    }

    #[test]
    fn what_the_cut_left_of_a_secret_is_left_out() {
        let secrets = ["s3cr3t-value-42".to_owned()];
        let under = shown("value-42 and more", true, &secrets);
        assert!(under.ends_with("and more"), "{under}");
        assert!(!under.contains("value"), "{under}");
        assert_eq!(shown(" \n\n", false, &secrets), "");
    }

    #[test]
    fn a_short_secret_is_masked_as_a_word() {
        for word in ["1", "on", "true", "error", "s3cr3t"] {
            assert!(!is_short_secret(word), "{word}");
        }
        assert!(is_short_secret("a1b2"));
        let secrets = ["a1b2".to_owned()];
        let under = shown("pin=a1b2, xa1b2 a1b23 \"a1b2\"", false, &secrets);
        assert!(under.ends_with("pin=***, xa1b2 a1b23 \"***\""), "{under}");
    }

    #[test]
    fn the_user_and_password_of_a_proxy_are_secrets() {
        let env = HashMap::from([
            (
                "HTTPS_PROXY".to_owned(),
                "http://ivan:p@ss-word@proxy.example.com:3128".to_owned(),
            ),
            (
                "ALL_PROXY".to_owned(),
                "http://plain.example.com".to_owned(),
            ),
        ]);
        assert_eq!(proxy_secrets(&env), ["ivan:p@ss-word", "p@ss-word"]);
    }
}
