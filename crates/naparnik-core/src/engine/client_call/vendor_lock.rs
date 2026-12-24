//! Edits of objects locked by vendor support ([`crate::onec::support`]): asked about in every mode,
//! whatever the rules and the confirmations switch allow; a refusal of the policy stands.

use std::path::PathBuf;
use std::sync::Arc;

use super::{State, Stop};
use crate::config::SupportMode;
use crate::onec::support::LockedObject;
use crate::onec::support::text::vendor_lock;
use crate::permissions::protected::resolve_opened;
use crate::permissions::{PolicyDecision, resolve_path};
use crate::refusal::{DenyReason, Note};

impl State {
    /// The locked objects the files belong to, without those the user agreed to change.
    pub(super) async fn locked_objects(
        &mut self,
        files: &[PathBuf],
    ) -> Result<Vec<LockedObject>, Stop> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let (support, cwd) = (Arc::clone(&self.config.support), self.config.cwd.clone());
        let project = self.config.project_root.clone();
        let files = files.to_vec();
        let check = tokio::task::spawn_blocking(move || {
            let files = files.iter().map(|file| resolve_opened(file, &cwd));
            let files: Vec<PathBuf> = files.collect();
            support.check(&resolve_path(&project, &cwd), &files)
        });
        let checked = self.race(check).await?.unwrap_or_default();
        for warning in checked.warnings {
            self.warn(warning);
        }
        Ok(checked.locked)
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
