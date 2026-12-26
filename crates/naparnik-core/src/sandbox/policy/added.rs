//! Project rules for directories added to the session and their use by a code agent.

use std::path::{Path, PathBuf};

use super::{PROJECT_WRITE_DENY, SandboxPolicy, canonical, home_write_deny, push_unique};
use crate::sandbox::{bwrap::PRIVATE_DIRS, git::GIT_DIR};

fn protect_settings(deny: &mut Vec<PathBuf>, dir: &Path) {
    for rel in PROJECT_WRITE_DENY {
        push_unique(deny, dir.join(rel));
    }
}

/// The part of an added directory in a write root, whichever contains the other.
fn overlap<'a>(dir: &'a Path, root: &'a Path) -> Option<&'a Path> {
    if dir.starts_with(root) {
        Some(dir)
    } else {
        root.starts_with(dir).then_some(root)
    }
}

impl SandboxPolicy {
    /// Adds a directory of the user's choice to the project ([`SandboxPolicy::extra_roots`]).
    pub fn add_root(&mut self, dir: &Path, home: Option<&Path>) {
        push_unique(&mut self.extra_roots, dir.to_path_buf());
        push_unique(&mut self.write_roots, dir.to_path_buf());
        push_unique(&mut self.git_roots, dir.to_path_buf());
        protect_settings(&mut self.write_deny, dir);
        if let Some(home) = home {
            self.home_write_deny = home_write_deny(&canonical(home), &self.write_roots);
        }
    }

    /// Apply the session's project rules where the agent can already write inside `dir`.
    /// Only the shared temp directory needs additional git roots. On Windows the git roots
    /// themselves grant write access ([`crate::sandbox::windows::plan`]) and temp is private.
    pub fn search_git_in(&mut self, dir: &Path) {
        if cfg!(windows) {
            return;
        }
        let dir = canonical(dir);
        let private = |root: &Path| PRIVATE_DIRS.iter().any(|(_, dest)| root == Path::new(dest));
        for root in self.write_roots.iter().filter(|root| !private(root)) {
            let temp = root == &self.temp_dir;
            // A worktree outside the shared temp directory can still have its git directory there.
            if temp && !dir.starts_with(root) {
                push_unique(&mut self.linked_git, dir.join(GIT_DIR));
            }
            let Some(part) = overlap(&dir, root) else {
                continue;
            };
            if temp {
                push_unique(&mut self.git_roots, part.to_path_buf());
            }
            push_unique(&mut self.restricted_roots, part.to_path_buf());
            protect_settings(&mut self.write_deny, part);
        }
    }

    /// Keep each setting's root, but walk nested directories just once.
    pub(in crate::sandbox) fn scan_roots(&self) -> impl Iterator<Item = &PathBuf> {
        let outermost = self.restricted_roots.iter().filter(move |root| {
            !self.project_roots().any(|other| root.starts_with(other))
                && !self
                    .restricted_roots
                    .iter()
                    .any(|other| other != *root && root.starts_with(other))
        });
        self.project_roots().chain(outermost)
    }

    pub(in crate::sandbox) fn scans(&self, path: &Path) -> bool {
        self.scan_roots().any(|dir| path.starts_with(dir))
    }

    /// For settings in a restricted directory, guard the way from the outermost write root.
    /// Other denials (in particular the original project) keep their own symlink checks.
    pub(in crate::sandbox) fn setting_root(&self, path: &Path) -> Option<&PathBuf> {
        let setting = self.restricted_roots.iter().any(|root| {
            path.strip_prefix(root)
                .is_ok_and(|rel| PROJECT_WRITE_DENY.iter().any(|name| rel == Path::new(name)))
        });
        if !setting {
            return self.project_of(path);
        }
        self.write_roots
            .iter()
            .filter(|root| path.starts_with(root))
            .min_by_key(|root| root.components().count())
    }
}
