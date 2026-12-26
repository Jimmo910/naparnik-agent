//! Edits of objects locked by vendor support ([`crate::onec::support`]): asked about in every mode,
//! whatever the rules and the confirmations switch allow; a refusal of the policy stands.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::{State, Stop};
use crate::config::SupportMode;
use crate::onec::support::LockedObject;
use crate::onec::support::text::vendor_lock;
use crate::permissions::protected::resolve_opened;
use crate::permissions::{PolicyDecision, resolve_path};
use crate::refusal::{DenyReason, Note};

/// What the files of an edit are at one moment.
#[derive(Debug, Default)]
pub(super) struct Seen {
    /// The files the OS would open, with the links followed.
    pub(super) targets: Vec<PathBuf>,
    /// The locked objects they belong to, without those the user agreed to change.
    pub(super) locked: Vec<LockedObject>,
}

/// Follow links up to the project root, keeping the names of the directories in the dump.
fn as_written(file: &Path, project: &Path, root: &Path) -> PathBuf {
    let (mut path, rest) = match file.strip_prefix(project) {
        Ok(rest) => (root.to_owned(), rest),
        Err(_) => (PathBuf::new(), file),
    };
    for part in rest.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            #[cfg(windows)]
            Component::Normal(name) => path.push(windows_name(name)),
            _ => path.push(part),
        }
    }
    path
}

/// Match the component spelling used by `resolve_opened` before it follows links.
#[cfg(windows)]
fn windows_name(typed: &std::ffi::OsStr) -> &std::ffi::OsStr {
    let file = typed.to_str().and_then(|name| name.split(':').next());
    let name = file.map(|name| name.trim_end_matches(['.', ' ']));
    name.filter(|name| !name.is_empty())
        .map_or(typed, std::ffi::OsStr::new)
}

impl State {
    pub(super) async fn look_at(&mut self, files: Vec<PathBuf>) -> Result<Seen, Stop> {
        if files.is_empty() {
            return Ok(Seen::default());
        }
        let (support, cwd) = (Arc::clone(&self.config.support), self.config.cwd.clone());
        let project = cwd.join(&self.config.project_root);
        let check = tokio::task::spawn_blocking(move || {
            let root = resolve_path(&project, &cwd);
            let targets = files.iter().map(|file| resolve_opened(file, &cwd));
            let mut paths: Vec<_> = targets.collect();
            for (i, file) in files.iter().enumerate() {
                let written = as_written(&cwd.join(file), &project, &root);
                if written != paths[i] {
                    paths.push(written);
                }
            }
            let checked = support.check(&root, &paths);
            // Only the resolved targets take part in the comparison before writing.
            paths.truncate(files.len());
            (paths, checked)
        });
        let (targets, checked) = self.race(check).await?.unwrap_or_default();
        for warning in checked.warnings {
            self.warn(warning);
        }
        Ok(Seen {
            targets,
            locked: checked.locked,
        })
    }

    /// The decision of the policy with the question about `locked` added.
    pub(super) fn with_vendor_lock(
        &self,
        decision: PolicyDecision,
        locked: &[LockedObject],
    ) -> PolicyDecision {
        if locked.is_empty() {
            return decision;
        }
        let other = match decision {
            PolicyDecision::Deny { .. } => return decision,
            PolicyDecision::Ask { reason, .. } => reason,
            PolicyDecision::Allow => None,
        };
        if self.config.non_interactive || self.config.support.mode() == SupportMode::Deny {
            let reason = DenyReason::VendorLock(locked.to_vec());
            return PolicyDecision::Deny { reason };
        }
        let reasons = [Some(vendor_lock(locked)), other];
        let reasons: Vec<String> = reasons.into_iter().flatten().collect();
        PolicyDecision::ask(Some(reasons.join("; ")))
    }
}

/// Why a "no" refuses a call: what is locked says it, for the model also after a comment (nobody
/// may have been asked: the question of an agent in `exec`).
pub(super) fn refused_texts(comment: Option<String>, locked: &[LockedObject]) -> (String, String) {
    if locked.is_empty() {
        return Note::user_comment(comment);
    }
    let model = DenyReason::VendorLock(locked.to_vec()).model();
    match comment.filter(|c| !c.trim().is_empty()) {
        Some(comment) => (format!("{comment}\n{model}"), comment),
        None => (model, vendor_lock(locked)),
    }
}
