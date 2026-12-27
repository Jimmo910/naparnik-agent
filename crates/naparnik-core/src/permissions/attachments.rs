//! Files explicitly chosen by the user. No tool, sandbox change or serializable path.
//! Run these blocking checks off the UI thread.

use std::fmt;
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use naparnik_api::{AttachmentKind, attachment_filename, attachment_size_limit};
use sha2::{Digest, Sha256};

use super::{PermissionPolicy, is_secret_name};
use crate::config::attachment_consent::{Consent, ConsentError};

mod access;
mod format;
mod office;
mod text;

use access::Selected;
use format::Format;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("{}", text::FORMAT)]
    Format,
    #[error("{}", text::too_large(filename, *size))]
    TooLarge { filename: String, size: u64 },
    #[error("{}", text::COUNT)]
    Count,
    #[error("{}", text::unreadable(.0))]
    Unreadable(String),
    #[error("{}", text::duplicate(.0))]
    Duplicate(String),
    #[error("{}", text::SECRET)]
    Secret,
    #[error("{}", text::DENIED)]
    Denied,
    #[error("{}", text::CLIPBOARD)]
    Clipboard,
    #[error("{}", text::changed(.0))]
    Changed(String),
    #[error("{}", text::CANCELLED)]
    Cancelled,
    #[error("{}", text::NO_CONSENT)]
    NoConsent,
    #[error("{}", text::CONSENT_ERROR)]
    ConsentUnavailable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadAnswer {
    AllowOnce,
    #[default]
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadReason {
    Rule,
    Outside,
}

/// Only for a direct question to the user. Never journal or log the screen text.
pub struct ReadPrompt {
    reason: ReadReason,
    screen: String,
}

impl ReadPrompt {
    pub fn reason(&self) -> ReadReason {
        self.reason
    }

    pub fn for_screen(&self) -> &str {
        &self.screen
    }
}

impl fmt::Debug for ReadPrompt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadPrompt")
            .field("reason", &self.reason)
            .finish_non_exhaustive()
    }
}

/// The checked bytes are immutable even when a writer changes the file during upload.
/// Keep them out of the protocol, history and diagnostics.
pub struct CheckedAttachment {
    filename: String,
    kind: AttachmentKind,
    sha256: [u8; 32],
    bytes: Arc<[u8]>,
    source: Option<Selected>,
}

impl fmt::Debug for CheckedAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CheckedAttachment")
            .field("filename", &self.filename)
            .field("kind", &self.kind)
            .field("size_bytes", &self.size_bytes())
            .finish_non_exhaustive()
    }
}

impl CheckedAttachment {
    /// Both questions, if needed, precede opening the file. A noninteractive caller cancels.
    pub fn from_path(
        policy: &PermissionPolicy,
        cwd: &Path,
        path: &Path,
        ask: impl FnMut(&ReadPrompt) -> ReadAnswer,
    ) -> Result<Self, Refusal> {
        let name = checked_name(&path.to_string_lossy())?;
        let (source, bytes) = Selected::read(policy, cwd, path, &name, ask)?;
        Self::checked(name, bytes, Some(source))
    }

    /// An explicitly supplied image, e.g. the PNG encoded from a clipboard selection.
    pub fn picture(name: &str, bytes: Vec<u8>) -> Result<Self, Refusal> {
        let name = checked_name(name)?;
        check_size(&name, bytes.len() as u64)?;
        Self::checked(name, bytes, None)
    }

    fn checked(
        filename: String,
        bytes: Vec<u8>,
        source: Option<Selected>,
    ) -> Result<Self, Refusal> {
        let kind = Format::detect(&filename, &bytes)?.kind();
        if source.is_none() && kind != AttachmentKind::Image {
            return Err(Refusal::Format);
        }
        Ok(Self {
            filename,
            kind,
            sha256: Sha256::digest(&bytes).into(),
            bytes: bytes.into(),
            source,
        })
    }

    pub fn filename(&self) -> &str {
        &self.filename
    }

    pub fn size_bytes(&self) -> u64 {
        self.bytes.len() as u64
    }

    pub fn kind(&self) -> AttachmentKind {
        self.kind
    }

    pub fn sha256(&self) -> &[u8; 32] {
        &self.sha256
    }

    /// Check the entire draft before the first upload.
    pub fn recheck(&self, policy: &PermissionPolicy) -> Result<(), Refusal> {
        if let Some(source) = &self.source
            && !source.matches(policy, &self.bytes)
        {
            return Err(Refusal::Changed(self.filename.clone()));
        }
        Ok(())
    }

    /// Call immediately before each upload, including a retry. Only the original bytes leave.
    pub fn reader(
        &self,
        policy: &PermissionPolicy,
        consent: &Consent,
    ) -> Result<Cursor<Arc<[u8]>>, Refusal> {
        self.recheck(policy)?;
        require_consent(consent)?;
        Ok(Cursor::new(Arc::clone(&self.bytes)))
    }
}

pub fn require_consent(consent: &Consent) -> Result<(), Refusal> {
    match consent.is_granted() {
        Ok(true) => Ok(()),
        Ok(false) => Err(Refusal::NoConsent),
        Err(ConsentError) => Err(Refusal::ConsentUnavailable),
    }
}

fn checked_name(path: &str) -> Result<String, Refusal> {
    let name = attachment_filename(path);
    if is_secret_name(name) {
        return Err(Refusal::Secret);
    }
    if matches!(name.trim(), "" | "." | "..")
        || name.chars().any(char::is_control)
        || crate::display::hides(name)
    {
        return Err(Refusal::Unreadable(text::FILE.to_owned()));
    }
    Ok(name.to_owned())
}

fn check_size(filename: &str, size: u64) -> Result<(), Refusal> {
    if size > attachment_size_limit(filename) {
        return Err(Refusal::TooLarge {
            filename: filename.to_owned(),
            size,
        });
    }
    Ok(())
}

#[cfg(test)]
mod office_tests;
#[cfg(test)]
mod tests;
