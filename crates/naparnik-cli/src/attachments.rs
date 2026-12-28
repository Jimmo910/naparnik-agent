//! A private draft for one message. Call only in response to an explicit user action.
//! No model tool constructs it.

mod flow;
pub(crate) mod path;
pub(crate) mod text;

pub use flow::Uploads;
pub(crate) use flow::selects_file;

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use naparnik_api::Client;
use naparnik_core::config::FoundKey;
use naparnik_core::config::attachment_consent::Consent;
use naparnik_core::permissions::attachments::{CheckedAttachment, ReadAnswer, ReadPrompt, Refusal};
use naparnik_core::permissions::{PermissionPolicy, RuleError};
use naparnik_core::protocol::Event;
use naparnik_core::slash::files;

use crate::context::Context;
use crate::session::guarded_paths;

pub(crate) const MAX_FILES: usize = 10;

/// Use the same effective settings and protected places as file tools, without modifying the
/// session's permissions. Additional tool directories are still outside the project for uploads.
pub fn file_policy(ctx: &Context) -> Result<PermissionPolicy, RuleError> {
    let settings = &ctx.config.settings;
    PermissionPolicy::new(
        settings.mode,
        &settings.permissions,
        &ctx.config.project_root,
        guarded_paths(ctx),
    )
}

/// Use one key lookup for both the session client and its upload consent.
pub fn client_with_consent(ctx: &Context, found: FoundKey) -> anyhow::Result<(Client, Consent)> {
    let key = found.key.clone();
    let client = ctx.client_with(found)?;
    let consent = Consent::new(&ctx.dirs, &client, &key)?;
    #[cfg(windows)]
    let consent = consent.with_link_count(naparnik_winsandbox::names);
    Ok((client, consent))
}

/// The engine supplies its current session policy at each upload attempt.
pub fn upload_reader(
    file: Arc<CheckedAttachment>,
    consent: Consent,
) -> impl Fn(&PermissionPolicy) -> Result<Cursor<Arc<[u8]>>, String> + Send + Sync + 'static {
    move |policy| file.reader(policy, &consent).map_err(|e| e.to_string())
}

#[derive(Clone, Default)]
pub struct Draft {
    files: Vec<Arc<CheckedAttachment>>,
}

impl Draft {
    pub fn files(&self) -> &[Arc<CheckedAttachment>] {
        &self.files
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.files.len() {
            self.files.remove(index);
        }
    }

    pub fn add_file(
        &mut self,
        policy: &PermissionPolicy,
        cwd: &Path,
        path: &Path,
        ask: impl FnMut(&ReadPrompt) -> ReadAnswer,
    ) -> Result<(), Refusal> {
        self.add(&path.to_string_lossy(), || {
            CheckedAttachment::from_path(policy, cwd, path, ask)
        })
    }

    pub fn add_picture(&mut self, name: &str, bytes: Vec<u8>) -> Result<(), Refusal> {
        self.add(name, || CheckedAttachment::picture(name, bytes))
    }

    pub(crate) fn add_checked(&mut self, file: CheckedAttachment) -> Result<(), Refusal> {
        let name = file.filename().to_owned();
        self.add(&name, || Ok(file))
    }

    fn add(
        &mut self,
        input: &str,
        check: impl FnOnce() -> Result<CheckedAttachment, Refusal>,
    ) -> Result<(), Refusal> {
        if self.files.len() >= MAX_FILES {
            return Err(Refusal::count(input));
        }
        let file = check()?;
        if let Some(first) = self
            .files
            .iter()
            .find(|other| other.sha256() == file.sha256())
        {
            return Err(Refusal::duplicate(&file, first));
        }
        self.files.push(Arc::new(file));
        Ok(())
    }

    /// Before sending any bytes, check the whole batch without disturbing the draft.
    /// Then use CheckedAttachment::reader immediately before each individual upload.
    pub fn preflight(&self, policy: &PermissionPolicy, consent: &Consent) -> Result<(), Refusal> {
        if let Some(first) = self.files.first() {
            first.require_consent(consent)?;
        }
        for file in &self.files {
            file.recheck(policy)?;
        }
        Ok(())
    }
}

/// Uploads in a turn are sequential. The index distinguishes equal file names.
#[derive(Default)]
pub(crate) struct Progress {
    last: Option<(usize, u64, bool)>,
}

impl Progress {
    pub(crate) fn update(&mut self, event: &Event) -> Option<String> {
        let Event::AttachmentProgress {
            index,
            sent,
            size_bytes,
            processing,
            ..
        } = event
        else {
            return None;
        };
        let tenth = sent
            .saturating_mul(10)
            .checked_div(*size_bytes)
            .unwrap_or(0)
            .min(10);
        let current = (*index, tenth, *processing);
        if self.last.replace(current) == Some(current) {
            return None;
        }
        files::text::progress(event)
    }
}

#[cfg(test)]
mod tests;
