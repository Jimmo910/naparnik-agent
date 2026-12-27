//! Personal upload consent, independent of project settings, mode and tool permissions.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use naparnik_api::ApiKey;
use serde::{Deserialize, Serialize};

use super::{Dirs, trust};
use crate::permissions::attachments::CheckedAttachment;

mod text;

const FILE: &str = "attachment-consent.toml";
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

#[derive(Debug, thiserror::Error)]
#[error("{}", text::STORE_ERROR)]
pub struct ConsentError;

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
pub struct Consent {
    path: PathBuf,
    entry: Entry,
}

impl Consent {
    /// Pass the address and key of the client that will upload the file.
    pub fn new(dirs: &Dirs, service: &str, key: &ApiKey) -> Self {
        Self {
            path: dirs.config.join(FILE),
            entry: Entry {
                service_sha256: trust::sha256_hex(service.as_bytes()),
                key_sha256: trust::sha256_hex(key.expose_secret().as_bytes()),
                version: WARNING_VERSION,
            },
        }
    }

    /// Read again for each upload so withdrawal by another session takes effect.
    pub fn is_granted(&self) -> Result<bool, ConsentError> {
        Ok(load(&self.path)?.grants.contains(&self.entry))
    }

    pub fn question(&self, file: &CheckedAttachment) -> Question<'_> {
        Question {
            consent: self,
            text: text::question(file.filename(), file.size_bytes()),
        }
    }

    /// Withdraw for this address and key, including answers to older warnings.
    pub fn withdraw(&self) -> Result<(), ConsentError> {
        self.update(false)
    }

    fn update(&self, grant: bool) -> Result<(), ConsentError> {
        let dir = self.path.parent().ok_or(ConsentError)?;
        fs::create_dir_all(dir).map_err(|_| ConsentError)?;
        // Lock a stable sibling across read-modify-replace. A concurrent grant for another
        // key must never bring a withdrawn answer back.
        let _lock = lock(&self.path.with_added_extension("lock"))?;
        let mut saved = load(&self.path)?;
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
        let body = toml::to_string(&saved).map_err(|_| ConsentError)?;
        persist(dir, &self.path, &body).map_err(|_| ConsentError)
    }
}

/// The file name and size belong to the prompt only. No parsing of typed or pasted text.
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
        Ok(true)
    }
}

fn regular_or_missing(path: &Path) -> Result<bool, ConsentError> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Ok(m) if m.is_file() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if m.permissions().mode() & 0o077 != 0 {
                    return Err(ConsentError);
                }
            }
            Ok(true)
        }
        _ => Err(ConsentError),
    }
}

fn load(path: &Path) -> Result<Saved, ConsentError> {
    if !regular_or_missing(path)? {
        return Ok(Saved::default());
    }
    let raw = fs::read_to_string(path).map_err(|_| ConsentError)?;
    toml::from_str(&raw).map_err(|_| ConsentError)
}

fn lock(path: &Path) -> Result<File, ConsentError> {
    regular_or_missing(path)?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|_| ConsentError)?;
    file.try_lock().map_err(|_| ConsentError)?;
    Ok(file)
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
