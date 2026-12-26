//! Edits of objects locked by vendor support ([`crate::onec::support`]): asked about in every mode,
//! whatever the rules and the confirmations switch allow; a refusal of the policy stands.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::{State, Stop};
use crate::config::SupportMode;
use crate::onec::support::LockedObject;
use crate::onec::support::text::vendor_lock;
use crate::permissions::protected::{opened, resolve_links};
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
            _ => path.push(part),
        }
    }
    path
}

/// The file to compare before writing, and its other paths for looking up owners in dumps.
fn edit_target(
    file: &Path,
    cwd: &Path,
    project: &Path,
    root: &Path,
    other: &mut Vec<PathBuf>,
) -> PathBuf {
    let file = opened(file, cfg!(windows));
    let mut names = vec![as_written(&cwd.join(&file), project, root)];
    let target = resolve_links(&file, cwd, |link, rest| {
        let mut prefix = link.to_owned();
        // Follow a chain one link at a time, bounding the work if the links change during the walk.
        for _ in 0..40 {
            let name = as_written(&prefix.join(rest), project, root);
            if !names.contains(&name) {
                names.push(name);
            }
            let Ok(next) = prefix.read_link() else {
                break;
            };
            prefix.pop();
            prefix.push(next);
        }
    });
    other.extend(names.into_iter().filter(|name| *name != target));
    target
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
            let mut other = Vec::new();
            let targets = files
                .iter()
                .map(|file| edit_target(file, &cwd, &project, &root, &mut other));
            let mut paths: Vec<_> = targets.collect();
            paths.extend(other);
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
