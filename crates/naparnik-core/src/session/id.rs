//! Session ids and where their journals live.
//!
//! An id is the UTC creation time plus six random base32 characters, `20261218T102030Z-k3q7ma`:
//! ids sort by time, are safe as file names on every OS, and say where the journal is:
//! `<data>/sessions/<YYYY>/<MM>/<id>.jsonl`.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::time::format_compact;

/// The sessions directory inside the program's data directory (`config::Dirs::data`).
pub const SESSIONS_DIR: &str = "sessions";
/// Extension of journal files.
pub const JOURNAL_EXT: &str = "jsonl";

/// Lower-case RFC 4648 base32 alphabet.
const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
const TIME_LEN: usize = 16; // YYYYMMDDTHHMMSSZ
const SUFFIX_LEN: usize = 6;
const ID_LEN: usize = TIME_LEN + 1 + SUFFIX_LEN;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A new session id for the current time.
pub fn new_session_id() -> String {
    new_session_id_at(SystemTime::now())
}

/// A new session id for `time`.
pub fn new_session_id_at(time: SystemTime) -> String {
    id_at(time, random_u64())
}

/// The id of a session started at `time`: six random characters, five bits of `bits` each.
fn id_at(time: SystemTime, mut bits: u64) -> String {
    let mut id = format_compact(time);
    id.push('-');
    for _ in 0..SUFFIX_LEN {
        // `bits & 31` < 32 = ALPHABET.len().
        id.push(char::from(
            ALPHABET[usize::try_from(bits & 31).unwrap_or(0)],
        ));
        bits >>= 5;
    }
    id
}

/// 64 unpredictable-enough bits: a randomly keyed std hasher over the clock, the process id and
/// a per-process counter (ids of one second only need not to collide, not to be secret).
fn random_u64() -> u64 {
    #[cfg(test)]
    if let Some(source) = SOURCE.with(std::cell::Cell::get) {
        return source();
    }
    let mut hasher = RandomState::new().build_hasher();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.finish()
}

// The bits a test gives instead of the hasher of `random_u64`: six characters are thirty bits, and
// a thousand draws from them collide once in a few thousand runs, which would say nothing about the
// program.
#[cfg(test)]
thread_local! {
    static SOURCE: std::cell::Cell<Option<fn() -> u64>> = const { std::cell::Cell::new(None) };
}

/// Whether `id` has the form of a session id (so it can be used as a file name safely).
pub fn is_session_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == ID_LEN
        && b[..8].iter().all(u8::is_ascii_digit)
        && b[8] == b'T'
        && b[9..15].iter().all(u8::is_ascii_digit)
        && b[15] == b'Z'
        && b[16] == b'-'
        && b[TIME_LEN + 1..].iter().all(|c| ALPHABET.contains(c))
}

/// `<data_dir>/sessions`.
pub fn sessions_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(SESSIONS_DIR)
}

/// `<data_dir>/sessions/<YYYY>/<MM>/<id>.jsonl`; `None` when `id` is not a session id.
pub fn journal_path(data_dir: &Path, id: &str) -> Option<PathBuf> {
    if !is_session_id(id) {
        return None;
    }
    Some(
        sessions_dir(data_dir)
            .join(&id[..4])
            .join(&id[4..6])
            .join(format!("{id}.{JOURNAL_EXT}")),
    )
}

/// The session id of a journal file name (`<id>.jsonl`), if it is one.
pub(crate) fn id_of_journal(path: &Path) -> Option<&str> {
    if path.extension().and_then(std::ffi::OsStr::to_str) != Some(JOURNAL_EXT) {
        return None;
    }
    path.file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|s| is_session_id(s))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::time::Duration;

    use super::*;

    #[test]
    fn id_has_time_prefix_and_six_base32_chars() {
        let t = UNIX_EPOCH + Duration::from_secs(1_797_589_230);
        let id = new_session_id_at(t);
        assert!(id.starts_with("20261218T102030Z-"), "{id}");
        assert_eq!(id.len(), 23);
        assert!(is_session_id(&id), "{id}");
        assert!(is_session_id(&new_session_id()));
    }

    #[must_use]
    struct SourceGuard(Option<fn() -> u64>);

    impl Drop for SourceGuard {
        fn drop(&mut self) {
            SOURCE.set(self.0);
        }
    }

    /// Makes [`random_u64`] use `source` on this thread until the guard is dropped.
    fn take_bits_from(source: fn() -> u64) -> SourceGuard {
        SourceGuard(SOURCE.replace(Some(source)))
    }

    /// The bits of [`ids_are_unique_and_sort_by_time`]: a counter, so that every draw differs.
    fn counting() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    #[test]
    fn ids_are_unique_and_sort_by_time() {
        let t = UNIX_EPOCH + Duration::from_secs(1_797_589_230);
        // Six characters are the low thirty bits of the random value, so a thousand draws of a
        // hash from them collide once in a few thousand runs. The bits are a counter here, and
        // they come the way the program gets them, through `new_session_id_at`.
        let source = take_bits_from(counting);
        let ids: HashSet<String> = (0..1000).map(|_| new_session_id_at(t)).collect();
        assert_eq!(ids.len(), 1000);
        let earlier = new_session_id_at(t - Duration::from_secs(1));
        let later = new_session_id_at(t + Duration::from_secs(1));
        assert!(ids.iter().all(|id| earlier < *id && *id < later));
        drop(source);
        assert!(SOURCE.get().is_none());

        // Zero and the 30 single-bit inputs (bits 0 through 29) give distinct ids.
        // Bit 30 alone gives the same id as zero.
        let mut bits: HashSet<String> = (0..30_u32).map(|bit| id_at(t, 1_u64 << bit)).collect();
        bits.insert(id_at(t, 0));
        assert_eq!(bits.len(), 31);
        assert_eq!(id_at(t, 0), id_at(t, 1 << 30));
    }

    #[test]
    fn invalid_ids_are_refused() {
        for bad in [
            "",
            "20261218T102030Z",
            "20261218T102030Z-ABCDEF",
            "20261218T102030Z-abc1ef",
            "20261218X102030Z-abcdef",
            "../../../etc/passwd/abc",
            "20261218T102030Z-abcdefg",
        ] {
            assert!(!is_session_id(bad), "{bad}");
            assert_eq!(journal_path(Path::new("d"), bad), None);
        }
    }

    #[test]
    fn journal_path_is_by_year_and_month() {
        let id = "20261218T102030Z-abc234";
        assert_eq!(
            journal_path(Path::new("data"), id),
            Some(
                Path::new("data")
                    .join("sessions")
                    .join("2026")
                    .join("12")
                    .join("20261218T102030Z-abc234.jsonl")
            )
        );
        let path = journal_path(Path::new("data"), id).unwrap();
        assert_eq!(id_of_journal(&path), Some(id));
        assert_eq!(id_of_journal(Path::new("x/notes.jsonl")), None);
        assert_eq!(
            id_of_journal(Path::new("x/20261218T102030Z-abc234.txt")),
            None
        );
    }
}
