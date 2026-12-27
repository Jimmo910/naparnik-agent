//! A private draft for one message. Call only in response to an explicit user action.
//! No command or model tool constructs it.

use std::path::Path;

use naparnik_core::config::attachment_consent::Consent;
use naparnik_core::permissions::attachments::{
    CheckedAttachment, ReadAnswer, ReadPrompt, Refusal, require_consent,
};
use naparnik_core::permissions::{PermissionPolicy, RuleError};

use crate::context::Context;
use crate::session::guarded_paths;

const MAX_FILES: usize = 10;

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

#[derive(Default)]
pub struct Draft {
    files: Vec<CheckedAttachment>,
}

impl Draft {
    pub fn files(&self) -> &[CheckedAttachment] {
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
        self.add(|| CheckedAttachment::from_path(policy, cwd, path, ask))
    }

    pub fn add_picture(&mut self, name: &str, bytes: Vec<u8>) -> Result<(), Refusal> {
        self.add(|| CheckedAttachment::picture(name, bytes))
    }

    fn add(
        &mut self,
        check: impl FnOnce() -> Result<CheckedAttachment, Refusal>,
    ) -> Result<(), Refusal> {
        if self.files.len() >= MAX_FILES {
            return Err(Refusal::Count);
        }
        let file = check()?;
        if let Some(first) = self
            .files
            .iter()
            .find(|other| other.sha256() == file.sha256())
        {
            return Err(Refusal::Duplicate(first.filename().to_owned()));
        }
        self.files.push(file);
        Ok(())
    }

    /// Before sending any bytes, check the whole batch without disturbing the draft.
    /// Then use CheckedAttachment::reader immediately before each individual upload.
    pub fn preflight(&self, policy: &PermissionPolicy, consent: &Consent) -> Result<(), Refusal> {
        if !self.files.is_empty() {
            require_consent(consent)?;
        }
        for file in &self.files {
            file.recheck(policy)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
