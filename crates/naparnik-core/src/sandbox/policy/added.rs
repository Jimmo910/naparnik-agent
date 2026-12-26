//! Project rules for directories added to the session and their use by a code agent.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{fs, io};

use super::{PROJECT_WRITE_DENY, SandboxPolicy, canonical, home_write_deny, push_unique};
use crate::permissions::is_secret_name;
use crate::sandbox::{bwrap::PRIVATE_DIRS, git::GIT_DIR};

fn protect_settings(deny: &mut Vec<PathBuf>, dir: &Path) {
    for rel in PROJECT_WRITE_DENY {
        push_unique(deny, dir.join(rel));
    }
}

/// The part of an added directory in a command's view or write root.
pub(in crate::sandbox) fn overlap<'a>(dir: &'a Path, root: &'a Path) -> Option<&'a Path> {
    if dir.starts_with(root) {
        Some(dir)
    } else {
        root.starts_with(dir).then_some(root)
    }
}

fn lists_directory(name: &OsStr, entries: impl Iterator<Item = io::Result<fs::DirEntry>>) -> bool {
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        if entry.file_name() == name {
            return entry.file_type().is_ok_and(|kind| kind.is_dir());
        }
    }
    false
}

/// Check each directory on the way from the outer root to the nested project.
fn covers(outer: &Path, root: &Path) -> bool {
    if root == outer || !root.starts_with(outer) {
        return false;
    }
    let mut dir = root;
    while dir != outer {
        let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
            return false;
        };
        if is_secret_name(&name.to_string_lossy())
            || !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir())
            || !parent
                .read_dir()
                .is_ok_and(|entries| lists_directory(name, entries))
        {
            return false;
        }
        dir = parent;
    }
    true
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

    /// Apply project rules to the parts of `dir` accessible to the agent.
    /// Only the shared temp directory needs additional git roots. On Windows the git roots
    /// themselves grant write access ([`crate::sandbox::windows::plan`]) and temp is private.
    pub fn restrict_added(&mut self, dir: &Path) {
        let dir = canonical(dir);
        let private = |root: &Path| PRIVATE_DIRS.iter().any(|(_, dest)| root == Path::new(dest));
        let mut writable = false;
        for root in self.write_roots.iter().filter(|root| !private(root)) {
            if cfg!(windows) && !self.git_roots.contains(root) {
                continue;
            }
            let temp = !cfg!(windows) && root == &self.temp_dir;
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
            writable |= part == dir;
            push_unique(&mut self.restricted_roots, part.to_path_buf());
            protect_settings(&mut self.write_deny, part);
        }
        if !cfg!(windows) && !writable {
            push_unique(&mut self.added_read_checks, dir);
        }
    }

    /// Walk a nested project only if no other project walk reaches it.
    /// Keep the outermost restricted directories outside the projects as well.
    pub(in crate::sandbox) fn scan_roots(&self) -> impl Iterator<Item = &PathBuf> {
        let projects = self
            .project_roots()
            .filter(move |root| !self.project_roots().any(|outer| covers(outer, root)));
        let outermost = self.restricted_roots.iter().filter(move |root| {
            !self.project_roots().any(|other| root.starts_with(other))
                && !self
                    .restricted_roots
                    .iter()
                    .any(|other| other != *root && root.starts_with(other))
        });
        projects.chain(outermost)
    }

    pub(in crate::sandbox) fn scans(&self, path: &Path) -> bool {
        self.scan_roots().any(|dir| path.starts_with(dir))
    }

    /// Seatbelt keeps this outermost write root and the directories down to the settings
    /// in place for both sessions and agents.
    /// Other denials (in particular the original project) keep their own symlink checks.
    pub(in crate::sandbox) fn setting_root(&self, path: &Path) -> Option<&PathBuf> {
        let project = self.project_roots().find(|root| path.starts_with(root));
        let restricted = self.restricted_roots.iter().any(|root| {
            path.strip_prefix(root)
                .is_ok_and(|rel| PROJECT_WRITE_DENY.iter().any(|name| rel == Path::new(name)))
        });
        if project.is_none() && !restricted {
            return None;
        }
        self.write_roots
            .iter()
            .filter(|root| path.starts_with(root))
            .min_by_key(|root| root.components().count())
            .or(project)
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::{fs, io};

    use super::lists_directory;

    #[test]
    fn directory_listing_matches_an_exact_directory_name() {
        let tmp = tempfile::tempdir().unwrap();
        let name = OsStr::new("Project");
        fs::create_dir(tmp.path().join(name)).unwrap();
        fs::write(tmp.path().join("file"), b"x").unwrap();
        let entries = || tmp.path().read_dir().unwrap();
        let error = || Err(io::Error::other("listing"));

        assert!(lists_directory(name, entries().chain([error()])));
        assert!(!lists_directory(OsStr::new("project"), entries()));
        assert!(!lists_directory(OsStr::new("file"), entries()));
        assert!(!lists_directory(name, std::iter::empty()));
        let interrupted = std::iter::once(error()).chain(entries());
        assert!(!lists_directory(name, interrupted));
    }
}
