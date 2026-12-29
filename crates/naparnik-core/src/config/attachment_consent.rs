//! Personal upload consent, independent of project settings, mode and tool permissions.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use naparnik_api::{ApiKey, Client};
use serde::{Deserialize, Serialize};

use super::{Dirs, trust};
use crate::permissions::attachments::CheckedAttachment;

mod text;

pub(crate) const FILE: &str = "attachment-consent.toml";
const LOCK: &str = "attachment-consent.toml.lock";
const RECOVERY: &str = "attachment-consent.toml.withdraw";
const WARNING_VERSION: u32 = 1;

/// Only an explicit answer to the storage warning can add an entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Choice {
    Allow,
    #[default]
    Cancel,
}

impl Choice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Allow => text::ALLOW,
            Self::Cancel => text::CANCEL,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsentError {
    WrongKey,
    Locked,
    WithdrawalLocked,
    Damaged,
    Access(&'static str),
    NotPrivate(&'static str),
    NotFile(&'static str),
    Io(&'static str),
}

impl std::error::Error for ConsentError {}

/// Snapshot for display only. Uploads always check `Consent::is_granted`.
pub struct Status {
    pub saved: bool,
    pub unavailable: Option<ConsentError>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    service_sha256: String,
    key_sha256: String,
    version: u32,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    grants: Vec<Entry>,
}

/// Keep neither the API key nor a potentially sensitive URL in the file.
#[derive(Clone)]
pub struct Consent {
    path: PathBuf,
    entry: Entry,
    withdrawing: Arc<AtomicBool>,
    #[cfg(windows)]
    names: Option<fn(&Path) -> io::Result<u32>>,
}

impl Consent {
    /// Scope the grant to the upload client's normalized address and actual key.
    pub fn new(dirs: &Dirs, client: &Client, key: &ApiKey) -> Result<Self, ConsentError> {
        if !client.uses_key(key) {
            return Err(ConsentError::WrongKey);
        }
        Ok(Self {
            path: dirs.config.join(FILE),
            withdrawing: Arc::new(AtomicBool::new(false)),
            #[cfg(windows)]
            names: None,
            entry: Entry {
                service_sha256: trust::sha256_hex(client.base_url().as_bytes()),
                key_sha256: trust::sha256_hex(key.expose_secret().as_bytes()),
                version: WARNING_VERSION,
            },
        })
    }

    /// The Windows host supplies GetFileInformationByHandle through its safe adapter.
    #[cfg(windows)]
    #[must_use]
    pub fn with_link_count(mut self, names: fn(&Path) -> io::Result<u32>) -> Self {
        self.names = Some(names);
        self
    }

    #[cfg(windows)]
    fn check_links(&self) -> Result<(), ConsentError> {
        let Some(count) = self.names else {
            return Ok(());
        };
        match count(&self.path) {
            Ok(1) => Ok(()),
            Ok(_) => Err(ConsentError::NotFile(FILE)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(store_error(FILE, &e)),
        }
    }

    fn saved(&self, for_update: bool) -> Result<Saved, ConsentError> {
        #[cfg(windows)]
        self.check_links()?;
        load(&self.path, for_update)
    }

    /// Report the stored choice even when the settings cannot be updated.
    pub fn status(&self) -> Result<Status, ConsentError> {
        let dir = self.path.parent().ok_or(ConsentError::Io(FILE))?;
        if !dir.try_exists().map_err(|e| store_error(FILE, &e))? {
            return Ok(Status {
                saved: false,
                unavailable: None,
            });
        }
        match self.checked_grant(false) {
            Ok(saved) => Ok(Status {
                saved,
                unavailable: None,
            }),
            Err(error) => Ok(Status {
                saved: self.saved(false)?.grants.contains(&self.entry),
                unavailable: Some(error),
            }),
        }
    }

    /// Read again for each upload so withdrawal by another session takes effect.
    pub fn is_granted(&self) -> Result<bool, ConsentError> {
        if self.withdrawing.load(Ordering::Acquire)
            || !self.saved(true)?.grants.contains(&self.entry)
        {
            return Ok(false);
        }
        self.checked_grant(true)
    }

    fn checked_grant(&self, for_upload: bool) -> Result<bool, ConsentError> {
        let dir = self.path.parent().ok_or(ConsentError::Io(FILE))?;
        let _lock = update_lock(dir, true)?;
        // Withdrawal replaces the file through a temporary file in the same directory.
        let _staged = tempfile::NamedTempFile::new_in(dir).map_err(|e| store_error(FILE, &e))?;
        let saved = self.saved(true)?.grants.contains(&self.entry);
        Ok(saved && (!for_upload || !self.withdrawing.load(Ordering::Acquire)))
    }

    pub fn question(&self, files: &[Arc<CheckedAttachment>]) -> Option<Question<'_>> {
        files.first()?;
        Some(self.storage_question(files))
    }

    /// Only the explicit terminal command can ask before files have been selected.
    pub fn advance_question(&self) -> Question<'_> {
        self.storage_question(&[])
    }

    fn storage_question(&self, files: &[Arc<CheckedAttachment>]) -> Question<'_> {
        Question {
            consent: self,
            text: text::question(files),
        }
    }

    /// Withdraw for this address and key, including answers to older warnings.
    pub fn withdraw(&self) -> Result<(), ConsentError> {
        // Pause all copies in this session immediately, also while a retry is needed.
        self.withdrawing.store(true, Ordering::Release);
        self.update(false)?;
        self.withdrawing.store(false, Ordering::Release);
        Ok(())
    }

    fn update(&self, grant: bool) -> Result<(), ConsentError> {
        let dir = self.path.parent().ok_or(ConsentError::Io(FILE))?;
        fs::create_dir_all(dir).map_err(|e| store_error(FILE, &e))?;
        // Lock a stable sibling across read-modify-replace. A concurrent grant for another
        // key must never bring a withdrawn answer back.
        let _lock = update_lock(dir, grant)?;
        let mut saved = self.saved(true)?;
        let old_len = saved.grants.len();
        saved.grants.retain(|other| {
            other.key_sha256 != self.entry.key_sha256
                || other.service_sha256 != self.entry.service_sha256
        });
        if grant {
            saved.grants.push(self.entry.clone());
        } else if saved.grants.len() == old_len {
            return Ok(());
        }
        let body = toml::to_string(&saved).map_err(|_| ConsentError::Io(FILE))?;
        persist(dir, &self.path, &body).map_err(|e| store_error(FILE, &e))
    }
}

/// Names and sizes belong to the prompt only. No parsing of typed or pasted text.
pub struct Question<'a> {
    consent: &'a Consent,
    text: String,
}

impl Question<'_> {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn answer(self, choice: Choice) -> Result<bool, ConsentError> {
        if choice == Choice::Cancel {
            return Ok(false);
        }
        self.consent.update(true)?;
        self.consent.withdrawing.store(false, Ordering::Release);
        Ok(true)
    }
}

fn store_error(name: &'static str, error: &io::Error) -> ConsentError {
    match error.kind() {
        io::ErrorKind::PermissionDenied => ConsentError::Access(name),
        _ => ConsentError::Io(name),
    }
}

fn regular_or_missing(
    path: &Path,
    name: &'static str,
) -> Result<Option<fs::Metadata>, ConsentError> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_file() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt, PermissionsExt};
                if name == FILE && m.nlink() != 1 {
                    return Err(ConsentError::NotFile(name));
                }
                if m.permissions().mode() & 0o077 != 0 {
                    return Err(ConsentError::NotPrivate(name));
                }
            }
            Ok(Some(m))
        }
        Ok(_) => Err(ConsentError::NotFile(name)),
        Err(e) => Err(store_error(name, &e)),
    }
}

fn load(path: &Path, for_update: bool) -> Result<Saved, ConsentError> {
    let Some(metadata) = regular_or_missing(path, FILE)? else {
        return Ok(Saved::default());
    };
    // Windows requires a writable destination for the atomic replacement.
    if cfg!(windows) && for_update && metadata.permissions().readonly() {
        return Err(ConsentError::Access(FILE));
    }
    let raw = fs::read_to_string(path).map_err(|e| match e.kind() {
        io::ErrorKind::InvalidData => ConsentError::Damaged,
        _ => store_error(FILE, &e),
    })?;
    toml::from_str(&raw).map_err(|_| ConsentError::Damaged)
}

/// Acquire in a fixed order. Reads and grants hold both locks. A withdrawal
/// holds at least one and waits for each busy file.
fn update_lock(dir: &Path, require_both: bool) -> Result<(File, Option<File>), ConsentError> {
    let primary = match lock(&dir.join(LOCK)) {
        Ok(file) => file,
        Err(error) if require_both || error == ConsentError::Locked => return Err(error),
        Err(_) => return Ok((lock_file(&dir.join(RECOVERY), RECOVERY)?, None)),
    };
    match lock_file(&dir.join(RECOVERY), RECOVERY) {
        Ok(file) => Ok((primary, Some(file))),
        Err(error) if require_both || error == ConsentError::WithdrawalLocked => Err(error),
        Err(_) => Ok((primary, None)),
    }
}

fn lock(path: &Path) -> Result<File, ConsentError> {
    lock_file(path, LOCK)
}

fn lock_file(path: &Path, name: &'static str) -> Result<File, ConsentError> {
    let _ = regular_or_missing(path, name)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|e| store_error(name, &e))?;
    for _ in 0..50 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(10)),
            Err(TryLockError::Error(e)) => return Err(store_error(name, &e)),
        }
    }
    Err(if name == RECOVERY {
        ConsentError::WithdrawalLocked
    } else {
        ConsentError::Locked
    })
}

fn persist(dir: &Path, path: &Path, body: &str) -> io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        staged
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    staged.write_all(body.as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests;
