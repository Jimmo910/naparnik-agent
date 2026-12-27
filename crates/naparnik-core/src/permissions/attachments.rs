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

/// A refusal always identifies the selected file, never its directory or a link target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    filename: String,
    reason: Reason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Reason {
    Unsupported,
    Empty,
    Damaged,
    Mismatch,
    NotPicture,
    TooLarge(u64),
    Count,
    InvalidName,
    NotFile,
    Missing,
    NoAccess,
    Unreadable,
    Duplicate(String),
    Secret,
    Protected,
    Denied,
    NeedsApproval,
    Clipboard,
    Changed,
    Cancelled,
    NoConsent,
    ConsentUnavailable(ConsentError),
}

impl std::error::Error for Refusal {}

impl Refusal {
    // Internal callers already have the checked basename.
    fn new(filename: &str, reason: Reason) -> Self {
        Self {
            filename: filename.to_owned(),
            reason,
        }
    }

    fn for_input(input: &str, reason: Reason) -> Self {
        let name = attachment_filename(input);
        let shown = crate::display::sanitize(name).replace(['\n', '\t'], "_");
        let filename = if shown.trim().is_empty() {
            text::FILE
        } else {
            &shown
        };
        Self::new(filename, reason)
    }

    pub fn count(input: &str) -> Self {
        Self::for_input(input, Reason::Count)
    }

    pub fn clipboard(name: &str) -> Self {
        Self::for_input(name, Reason::Clipboard)
    }

    pub fn duplicate(file: &CheckedAttachment, first: &CheckedAttachment) -> Self {
        Self::new(file.filename(), Reason::Duplicate(first.filename.clone()))
    }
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
        let file = Self::embedded(name, bytes)?;
        if file.kind != AttachmentKind::Image {
            return Err(Refusal::new(&file.filename, Reason::NotPicture));
        }
        Ok(file)
    }

    /// The editor supplied these bytes. Never open a path to replace them.
    pub fn embedded(name: &str, bytes: Vec<u8>) -> Result<Self, Refusal> {
        let name = checked_name(name)?;
        check_size(&name, bytes.len() as u64)?;
        Self::checked(name, bytes, None)
    }

    /// Check the original name and location before changing a re-encoded image's
    /// extension. Editor buffers need not have a file on disk.
    pub fn embedded_access(
        original: &str,
        policy: &PermissionPolicy,
        cwd: &Path,
        path: Option<&Path>,
    ) -> Result<Vec<ReadReason>, Refusal> {
        use super::{PATHS_CASE_INSENSITIVE, PathVerdict, Rule, components_under, shown_root};

        let name = if original.is_empty() {
            text::FILE.to_owned()
        } else {
            checked_name(original)?
        };
        let Some(path) = path else {
            return Ok(Vec::new());
        };
        let guard = policy.guard();
        let root = guard.root();
        let (verdict, resolved) = guard.for_root(root).locate(path, cwd, false);
        if verdict == PathVerdict::Secret {
            return Err(Refusal::new(&name, Reason::Secret));
        }
        let named = cwd.join(path);
        let alias = components_under(&named, root).map(|parts| parts.join("/"));
        let absolute = shown_root(&named);
        let matches = |rule: &Rule| {
            let test = |name: &str| rule.matches_path("read_file", name, PATHS_CASE_INSENSITIVE);
            test(&resolved) || test(&absolute) || alias.as_deref().is_some_and(test)
        };
        if policy.deny.iter().any(matches) {
            return Err(Refusal::new(&name, Reason::Denied));
        }
        let mut reasons = Vec::new();
        if policy.ask.iter().any(matches) {
            reasons.push(ReadReason::Rule);
        }
        if verdict == PathVerdict::Outside || alias.is_none() {
            reasons.push(ReadReason::Outside);
        }
        Ok(reasons)
    }

    fn checked(
        filename: String,
        bytes: Vec<u8>,
        source: Option<Selected>,
    ) -> Result<Self, Refusal> {
        let kind = Format::detect(&filename, &bytes)?.kind();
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
        if let Some(source) = &self.source {
            source.recheck(policy, &self.filename, &self.bytes)?;
        }
        Ok(())
    }

    pub fn require_consent(&self, consent: &Consent) -> Result<(), Refusal> {
        match consent.is_granted() {
            Ok(true) => Ok(()),
            Ok(false) => Err(Refusal::new(&self.filename, Reason::NoConsent)),
            Err(e) => Err(Refusal::new(&self.filename, Reason::ConsentUnavailable(e))),
        }
    }

    /// Call immediately before each upload, including a retry. Only the original bytes leave.
    pub fn reader(
        &self,
        policy: &PermissionPolicy,
        consent: &Consent,
    ) -> Result<Cursor<Arc<[u8]>>, Refusal> {
        self.recheck(policy)?;
        self.require_consent(consent)?;
        Ok(Cursor::new(Arc::clone(&self.bytes)))
    }
}

fn checked_name(path: &str) -> Result<String, Refusal> {
    let name = attachment_filename(path);
    if matches!(name.trim(), "" | "." | "..")
        || name.chars().any(char::is_control)
        || crate::display::hides(name)
    {
        return Err(Refusal::for_input(path, Reason::InvalidName));
    }
    if is_secret_name(name) {
        return Err(Refusal::new(name, Reason::Secret));
    }
    Ok(name.to_owned())
}

fn check_size(filename: &str, size: u64) -> Result<(), Refusal> {
    if size > attachment_size_limit(filename) {
        return Err(Refusal::new(filename, Reason::TooLarge(size)));
    }
    Ok(())
}

#[cfg(test)]
mod office_tests;
#[cfg(test)]
mod tests;
