//! The read-only part of the secret scan for one command.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::{PRIVATE_DIRS, Readable, SandboxPolicy, View, canonical, has_secret_name, inside};
use super::{push_unique, readable, resolve};
use crate::sandbox::bwrap::BwrapBackend;
use crate::sandbox::policy::added::overlap;
use crate::sandbox::{ProjectScan, SandboxError, ScanLimits};

impl BwrapBackend {
    /// Use the same view to select the search paths and to build the mounts.
    pub(in crate::sandbox::bwrap) fn scanned_view(
        &self,
        policy: &SandboxPolicy,
        program: Option<&Path>,
    ) -> Result<(View, ProjectScan), SandboxError> {
        let mut view = self.view_for(policy, program);
        let search = searched(policy, Some(&view), &self.socket_masks);
        let scan = self
            .secrets
            .scan_in(policy, ScanLimits::default(), search)?;
        if !policy.added_read_checks.is_empty() {
            view.keep_private_masks(&scan.secrets);
        }
        Ok((view, scan))
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::sandbox) struct Search {
    pub(in crate::sandbox) dirs: Vec<PathBuf>,
    pub(in crate::sandbox) skip: BTreeSet<PathBuf>,
    pub(in crate::sandbox) secrets: Vec<PathBuf>,
}

/// Ordinary readable directories and the parts of added directories shown to this command.
/// A scan without a command uses the policy's own view.
pub(in crate::sandbox) fn searched(
    policy: &SandboxPolicy,
    view: Option<&View>,
    masks: &[PathBuf],
) -> Search {
    let mut search = Search::default();
    for path in &policy.readable {
        if let Readable::Shown(real) = readable(policy, path)
            && !policy.scans(&real)
        {
            push_unique(&mut search.dirs, real);
        }
    }
    if !policy.added_read_checks.is_empty() {
        match view {
            Some(view) => search.add_visible(policy, view, masks),
            None => search.add_visible(policy, &resolve(policy, &[], None, None), masks),
        }
    }
    let all = search.dirs.clone();
    search.dirs.retain(|dir| {
        !all.iter()
            .any(|other| other != dir && dir.starts_with(other))
    });
    search
}

impl Search {
    fn add_visible(&mut self, policy: &SandboxPolicy, view: &View, masks: &[PathBuf]) {
        let mut closed = policy.read_deny.clone();
        closed.extend(view.closed.iter().map(|path| canonical(path)));
        if !policy.network {
            closed.extend(masks.iter().map(|path| canonical(path)));
        }
        // A wide bind is covered by the private mount. An explicit bind below it
        // (such as a home tool in a temporary home) goes on top instead.
        closed.extend(view.covered_private_dirs().map(Path::to_path_buf));
        closed.extend(["/dev", "/proc"].map(PathBuf::from));
        for dir in &policy.added_read_checks {
            for shown in &view.shown {
                let Some(part) = overlap(dir, shown) else {
                    continue;
                };
                if policy.scans(part) || inside(part, &closed) || inside(part, &self.dirs) {
                    continue;
                }
                // A single file or a subtree may be shown below the added directory.
                if part.strip_prefix(dir).is_ok_and(has_secret_name) {
                    push_unique(&mut self.secrets, part.to_path_buf());
                } else if part.is_dir() {
                    push_unique(&mut self.dirs, part.to_path_buf());
                }
            }
        }
        // A read-only walk can surround both a closed directory and a writable part
        // already searched for secrets and sockets.
        self.skip.extend(
            closed
                .iter()
                .chain(policy.scan_roots())
                .filter(|path| inside(path, &self.dirs))
                .cloned(),
        );
    }
}

impl View {
    fn covered_private_dirs(&self) -> impl Iterator<Item = &Path> {
        PRIVATE_DIRS
            .into_iter()
            .map(|(_, dir)| Path::new(dir))
            .filter(|dir| inside(dir, &self.shown))
    }

    /// Private mounts discard host masks. Keep those for explicit read-only binds
    /// below a private mount, just as for other secrets found in the view.
    fn keep_private_masks(&mut self, secrets: &[PathBuf]) {
        for path in secrets {
            if super::in_private_tmp(path)
                && !self.covered_private_dirs().any(|dir| path.starts_with(dir))
                && inside(path, &self.shown)
            {
                push_unique(&mut self.closed, path.clone());
            }
        }
    }
}
