//! The lines the user sent, kept between sessions: one file per project in the data directory,
//! named by the hash of the project path like the personal rules file. One JSON object a line,
//! oldest first. A lock serializes rewrites across sessions. If the lock stays busy for about
//! a second, the new line stays only in the current session. On Unix only the user reads the
//! file (0600). A line that looks like it holds a secret, or starts with a space, is not kept.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::config::personal::project_hash;
use crate::sandbox::HIDDEN_ENV_SUFFIXES;
use crate::session::create_private_dir;

/// Most lines kept.
pub const MAX_ENTRIES: usize = 1000;
/// Larger messages stay in the interactive history of this run only.
pub const MAX_ENTRY_BYTES: usize = 64 * 1024;
/// Includes JSON escapes and record separators.
const MAX_FILE_BYTES: usize = 4 * 1024 * 1024;
/// Credential variables of the sandbox's list that have none of its endings, and `Pwd` of a
/// connection string.
const SECRET_NAMES: [&str; 5] = [
    "DATABASE_URL",
    "MYSQL_PWD",
    "PGPASSWORD",
    "SECRET_KEY_BASE",
    "PWD",
];
/// Give another instance this many tries 10 ms apart before skipping the line.
const LOCK_TRIES: u32 = 100;
const DAY_SECONDS: u64 = 86_400;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    /// Seconds since 1970.
    at: u64,
    text: String,
}

/// A private file with a text for another program of the user (the external editor): in a
/// directory of its own that only the user may enter, removed with everything the program left
/// in it when dropped.
#[derive(Debug)]
pub struct DraftFile {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

impl DraftFile {
    pub fn create(text: &str) -> io::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("naparnik-edit-")
            .tempdir()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        }
        let path = dir.path().join("message.md");
        private_file()
            .create_new(true)
            .open(&path)?
            .write_all(text.as_bytes())?;
        Ok(Self { _dir: dir, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The text as saved, without the byte order mark and the final line break editors add.
    pub fn read(&self) -> io::Result<String> {
        let text = std::fs::read_to_string(&self.path)?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let text = text.strip_suffix('\n').unwrap_or(text);
        Ok(text.strip_suffix('\r').unwrap_or(text).to_owned())
    }
}

/// Options for writing a file only the user reads (Unix: 0600).
fn private_file() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// The history file of one project.
#[derive(Debug)]
pub struct InputHistory {
    file: PathBuf,
    /// `sessions.keep_days`; 0 keeps every line.
    keep_days: u32,
    /// Values that are never written (the API key).
    secrets: Vec<String>,
    clock: fn() -> SystemTime,
}

impl InputHistory {
    pub fn new(
        data_dir: &Path,
        project_root: &Path,
        keep_days: u32,
        clock: fn() -> SystemTime,
    ) -> io::Result<Self> {
        let id = project_hash(project_root)?;
        Ok(Self {
            file: data_dir.join(format!("history-{id}.jsonl")),
            keep_days,
            secrets: Vec::new(),
            clock,
        })
    }

    /// Lines containing `value` are not written.
    #[must_use]
    pub fn with_secret(mut self, value: &str) -> Self {
        if !value.is_empty() {
            self.secrets.push(value.to_owned());
        }
        self
    }

    /// The file of the project.
    pub fn file(&self) -> &Path {
        &self.file
    }

    /// The kept lines, oldest first.
    pub fn load(&self) -> io::Result<Vec<String>> {
        Ok(self.entries()?.into_iter().map(|e| e.text).collect())
    }

    /// Adds `text` (a repeat of the newest line only renews it).
    pub fn add(&self, text: &str) -> io::Result<()> {
        if text.len() > MAX_ENTRY_BYTES
            || text.trim().is_empty()
            || text.starts_with(' ')
            || self.holds_secret(text)
        {
            return Ok(());
        }
        let dir = self.file.parent().unwrap_or(Path::new("."));
        create_private_dir(dir)?;
        let _lock = lock(&self.file.with_extension("lock"))?;
        let mut entries = self.entries()?;
        entries.pop_if(|last| last.text == text);
        entries.push(Entry {
            at: self.now(),
            text: text.to_owned(),
        });
        // Created readable by the user only; the rename replaces the old file as a whole.
        let mut new = tempfile::Builder::new()
            .prefix(".history.")
            .tempfile_in(dir)?;
        let mut remaining = MAX_FILE_BYTES;
        let mut records = Vec::new();
        for entry in entries.iter().rev().take(MAX_ENTRIES) {
            let mut record = serde_json::to_vec(entry)?;
            record.push(b'\n');
            if record.len() > remaining {
                break;
            }
            remaining -= record.len();
            records.push(record);
        }
        for record in records.iter().rev() {
            new.write_all(record)?;
        }
        new.as_file().sync_all()?;
        new.persist(&self.file).map_err(|e| e.error)?;
        Ok(())
    }

    fn now(&self) -> u64 {
        (self.clock)()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    /// The lines of the file not older than `keep_days`; a damaged line is skipped.
    fn entries(&self) -> io::Result<Vec<Entry>> {
        let mut file = match File::open(&self.file) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        // Older files can be larger. Read one extra byte to find the first complete record.
        let limit = MAX_FILE_BYTES as u64 + 1;
        let start = file.metadata()?.len().saturating_sub(limit);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(limit).read_to_end(&mut bytes)?;
        let keep = u64::from(self.keep_days) * DAY_SECONDS;
        let oldest = match keep {
            0 => 0,
            keep => self.now().saturating_sub(keep),
        };
        let mut records = bytes.split(|&b| b == b'\n');
        if bytes.len() > MAX_FILE_BYTES {
            records.next();
        }
        let mut entries: Vec<_> = records
            .rev()
            .filter_map(|line| serde_json::from_slice::<Entry>(line).ok())
            .filter(|entry| entry.at >= oldest && entry.text.len() <= MAX_ENTRY_BYTES)
            .take(MAX_ENTRIES)
            .collect();
        entries.reverse();
        Ok(entries)
    }

    fn holds_secret(&self, text: &str) -> bool {
        self.secrets.iter().any(|s| text.contains(s.as_str()))
            || text.contains("PRIVATE KEY-----")
            || has_bearer_token(text)
            || assigns_secret(text)
    }
}

fn lock(path: &Path) -> io::Result<File> {
    let file = private_file().create(true).truncate(false).open(path)?;
    for _ in 0..LOCK_TRIES {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    Err(io::ErrorKind::WouldBlock.into())
}

/// `Authorization: Bearer <token>`.
fn has_bearer_token(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.match_indices("bearer ").any(|(at, word)| {
        let rest = text[at + word.len()..].trim_start();
        rest.bytes().take_while(u8::is_ascii_graphic).count() >= 8
    })
}

/// `NAME=value` or `name: value` where the name is one of a credential.
fn assigns_secret(text: &str) -> bool {
    text.match_indices(['=', ':']).any(|(at, _)| {
        let head = text[..at].trim_end_matches([' ', '\t', '"', '\'']);
        let name = head
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or_default();
        let value = text[at + 1..].trim_start_matches([' ', '\t', '"', '\'', '=']);
        let length = value
            .chars()
            .take_while(|&c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ';' | ','))
            .count();
        length >= 4 && is_credential_name(name)
    })
}

/// A name the command sandbox hides as a credential (`*_TOKEN`, ...), the bare word of such an
/// ending (`token`, `password`) or one of [`SECRET_NAMES`]; ASCII case ignored.
fn is_credential_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    SECRET_NAMES.contains(&upper.as_str())
        || HIDDEN_ENV_SUFFIXES
            .iter()
            .any(|suffix| upper.ends_with(suffix) || suffix.get(1..) == Some(upper.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(n: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(n * DAY_SECONDS)
    }

    fn day_100() -> SystemTime {
        day(100)
    }

    fn day_140() -> SystemTime {
        day(140)
    }

    fn history(tmp: &Path, keep_days: u32, clock: fn() -> SystemTime) -> InputHistory {
        InputHistory::new(&tmp.join("data"), tmp, keep_days, clock).unwrap()
    }

    #[test]
    fn lines_survive_and_are_private_to_the_project_and_the_user() {
        let tmp = tempfile::tempdir().unwrap();
        let h = history(tmp.path(), 30, day_100);
        assert!(h.load().unwrap().is_empty());
        for line in ["первая", "многострочная\nстрока", "!cargo test", "первая"]
        {
            h.add(line).unwrap();
        }
        h.add("первая").unwrap();
        assert_eq!(
            history(tmp.path(), 30, day_100).load().unwrap(),
            ["первая", "многострочная\nстрока", "!cargo test", "первая"]
        );
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let other = InputHistory::new(&tmp.path().join("data"), &other, 30, day_100).unwrap();
        assert!(other.load().unwrap().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&h.file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn secrets_and_lines_starting_with_a_space_are_not_written() {
        let tmp = tempfile::tempdir().unwrap();
        let h = history(tmp.path(), 30, day_100).with_secret("nk-fake-key-1");
        for line in [
            " не запоминать",
            "мой ключ nk-fake-key-1",
            "!export GITHUB_TOKEN=abcdef123",
            "!$env:DB_PASSWORD = \"qwerty-1\"",
            "curl -H \"Authorization: Bearer abcdefgh12345\"",
            "Srvr=\"x\";Usr=\"u\";Pwd=\"qwerty\";",
            "password: hunter2",
            "-----BEGIN RSA PRIVATE KEY-----",
        ] {
            h.add(line).unwrap();
        }
        assert!(h.load().unwrap().is_empty(), "{:?}", h.load());
        let ordinary = [
            "почему токен не работает?",
            "let token = x;",
            "DISPLAY=:0 xterm",
            "bearer of bad news",
        ];
        for line in ordinary {
            h.add(line).unwrap();
        }
        assert_eq!(h.load().unwrap(), ordinary);
    }

    #[test]
    fn old_lines_and_lines_over_the_limit_are_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        history(tmp.path(), 30, day_100).add("старая").unwrap();
        assert!(history(tmp.path(), 30, day_140).load().unwrap().is_empty());
        assert_eq!(history(tmp.path(), 0, day_140).load().unwrap(), ["старая"]);
        history(tmp.path(), 30, day_140).add("новая").unwrap();
        assert_eq!(history(tmp.path(), 0, day_140).load().unwrap(), ["новая"]);
        let h = history(tmp.path(), 30, day_140);
        let many: String = (0..MAX_ENTRIES)
            .map(|i| format!("{{\"at\":{},\"text\":\"{i}\"}}\n", 140 * DAY_SECONDS))
            .collect();
        std::fs::write(&h.file, format!("не JSON\n{many}")).unwrap();
        h.add("ещё").unwrap();
        let lines = h.load().unwrap();
        assert_eq!(lines.len(), MAX_ENTRIES);
        assert_eq!(lines[0], "1");
        assert_eq!(lines[MAX_ENTRIES - 1], "ещё");
    }

    #[test]
    fn a_large_paste_is_skipped_instead_of_truncated() {
        let tmp = tempfile::tempdir().unwrap();
        let h = history(tmp.path(), 30, day_100);
        let boundary = "я".repeat(32 * 1024);
        h.add(&boundary).unwrap();
        h.add(&"x".repeat(1024 * 1024)).unwrap();
        assert_eq!(h.load().unwrap(), [boundary]);
    }

    #[test]
    fn the_file_keeps_whole_recent_entries_within_the_byte_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let h = history(tmp.path(), 30, day_100);
        h.add("old").unwrap();
        let entry = Entry {
            at: 100 * DAY_SECONDS,
            text: "\n".repeat(60 * 1024),
        };
        let line = format!("{}\n", serde_json::to_string(&entry).unwrap());
        let count = MAX_FILE_BYTES / line.len();
        std::fs::write(h.file(), line.repeat(count + 2)).unwrap();
        assert_eq!(h.load().unwrap().len(), count);
        // Escaped newlines count twice on disk. The last record displaces another old one.
        let newest = format!("z{}", entry.text);
        h.add(&newest).unwrap();
        let kept = h.load().unwrap();
        assert_eq!(kept.len(), count);
        assert_eq!(kept.last(), Some(&newest));
        assert!(std::fs::metadata(h.file()).unwrap().len() <= MAX_FILE_BYTES as u64);
    }

    #[test]
    fn two_writers_at_once_keep_every_line() {
        let tmp = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for writer in ["a", "b"] {
                let h = history(tmp.path(), 30, day_100);
                scope.spawn(move || {
                    for i in 0..30 {
                        // The other writer may hold the lock longer than one `add` waits.
                        while let Err(e) = h.add(&format!("{writer}{i}")) {
                            assert_eq!(e.kind(), io::ErrorKind::WouldBlock, "{e}");
                        }
                    }
                });
            }
        });
        assert_eq!(history(tmp.path(), 30, day_100).load().unwrap().len(), 60);
    }
}
