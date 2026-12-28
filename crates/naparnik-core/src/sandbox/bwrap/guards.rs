//! A bind mount sticks to its directory entry and moves with a renamed parent. So a command
//! that renames a directory between a write root and a protected path (a hidden secret, a
//! read-only `.git`, the program's files when the project root is the home directory) carries
//! the protected path away to a place the NEXT command does not protect (`mv conf conf2 && mkdir
//! conf && : > conf/.env`, then `cat conf2/.env`).
//!
//! The construction: every directory between the outermost write root that contains a protected
//! path and that path is bound onto itself read-write ([`rename_guards`]). Its contents stay
//! writable as before, but a mount point cannot be renamed or removed (`EBUSY`), so the chain
//! from the root to every protected path is fixed for the command. Directories inside a
//! read-only or hidden path are left out (they cannot be changed anyway; a read-write bind there
//! would make them writable). The cost: one more mount per such directory, and a rename of a
//! file or directory from one of these directories into another (across mount points) fails with
//! `EXDEV` - `mv` then copies and removes, a program that calls `rename` itself gets the error.
//!
//! Past [`MAX_MOUNTS`] mounts in all the command is refused ([`SandboxError::TooManyMounts`]):
//! the argument list of `bwrap` (every path twice) has to fit into the OS limit of an argument
//! list (usually 2 MiB) and every mount costs time before each command.
//!
//! A protected path is bound at its canonical target, so a symlink on the way to it (`~/.config`
//! a link into a dotfiles directory, with the project root at the home directory) is not
//! protected: a command could replace the link with a directory of its own, and the next start
//! of the program would read its settings there. [`symlink_on_the_way`] finds such a
//! link inside a write root for every path of [`SandboxPolicy::symlink_free`], and the command is
//! refused naming it ([`SandboxError::ProtectedSymlink`]), as for a symlinked `.git`.
//!
//! What a rename guard cannot fix is a protected path that disappeared between commands (removed
//! or moved from outside the sandbox, or by a command run without it): [`Baseline`] records the
//! protected paths of the policy that exist inside the write roots when the session starts, and a
//! later command is refused while one of them is missing.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use super::BwrapMounts;
use crate::sandbox::{SandboxError, SandboxPolicy};

/// Mounts of one command, at most (write roots, rename guards, read-only paths, hidden files and
/// directories, the private temp directories).
pub const MAX_MOUNTS: usize = 4_000;

/// The directories to bind onto themselves so that no directory between a write root and a
/// protected path of `mounts` can be renamed: for each read-only path, hidden file and hidden
/// directory that lies inside a write root, every directory strictly between the outermost such
/// root and the path, except the write roots themselves (already mount points) and directories
/// inside (or equal to) a read-only path or a hidden directory. Sorted, without duplicates.
pub fn rename_guards(mounts: &BwrapMounts) -> Vec<PathBuf> {
    let fixed: Vec<&Path> = mounts
        .read_only
        .iter()
        .chain(&mounts.hidden_dirs)
        .map(PathBuf::as_path)
        .collect();
    let mut guards = BTreeSet::new();
    let protected = mounts
        .read_only
        .iter()
        .chain(&mounts.hidden_files)
        .chain(&mounts.hidden_dirs);
    for path in protected {
        let Some(root) = mounts
            .write_roots
            .iter()
            .filter(|root| path.starts_with(root) && path != *root)
            .min_by_key(|root| root.components().count())
        else {
            continue;
        };
        for dir in path.ancestors().skip(1) {
            if dir == root.as_path() || guards.contains(dir) {
                break;
            }
            let is_root = mounts.write_roots.iter().any(|r| r == dir);
            if !is_root && !fixed.iter().any(|q| dir.starts_with(q)) {
                guards.insert(dir.to_path_buf());
            }
        }
    }
    guards.into_iter().collect()
}

/// The first symlink strictly inside one of `write_roots` (canonical) on the way to `path` (as
/// given): each component is looked at with `lstat` on the canonical form of the path so far, so
/// links outside the write roots (a home directory that is itself a link) are followed. Stops
/// at the first missing component (nothing below it exists to be protected).
pub fn symlink_on_the_way(path: &Path, write_roots: &[PathBuf]) -> Option<PathBuf> {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => continue,
            Component::ParentDir => {
                resolved.pop();
                continue;
            }
            _ => {}
        }
        let next = resolved.join(component);
        let meta = fs::symlink_metadata(&next).ok()?;
        if !meta.file_type().is_symlink() {
            resolved = next;
            continue;
        }
        let inside = write_roots
            .iter()
            .any(|root| next.starts_with(root) && next != *root);
        if inside {
            return Some(next);
        }
        resolved = fs::canonicalize(&next).ok()?;
    }
    None
}

/// `Err` naming the first symlink inside a write root on the way to a path of
/// [`SandboxPolicy::symlink_free`].
pub fn refuse_protected_symlinks(policy: &SandboxPolicy) -> Result<(), SandboxError> {
    for path in &policy.symlink_free {
        if let Some(link) = symlink_on_the_way(path, &policy.write_roots) {
            return Err(SandboxError::ProtectedSymlink(link));
        }
    }
    Ok(())
}

/// How many mounts `mounts` makes ([`MAX_MOUNTS`]).
pub fn mount_count(mounts: &BwrapMounts) -> usize {
    mounts.write_roots.len()
        + mounts.guards.len()
        + mounts.read_only.len()
        + mounts.hidden_files.len()
        + mounts.hidden_dirs.len()
        + mounts.private_tmp.len()
        + mounts.view.shown.len()
}

/// `mounts` within `limit` mounts ([`MAX_MOUNTS`]), otherwise the refusal.
pub fn within_limit(mounts: &BwrapMounts, limit: usize) -> Result<(), SandboxError> {
    if mount_count(mounts) > limit {
        return Err(SandboxError::TooManyMounts { limit });
    }
    Ok(())
}

/// The protected paths of `policy` (read-deny, write-deny and home write-deny paths) that lie
/// inside one of its write roots and exist now, without settings behind a link.
fn existing_protected(policy: &SandboxPolicy) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let all = policy
        .read_deny
        .iter()
        .chain(&policy.write_deny)
        .chain(&policy.home_write_deny);
    for path in all {
        let inside = policy.write_roots.iter().any(|root| path.starts_with(root));
        let exists = path.symlink_metadata().is_ok() && !policy.is_linked_setting(path);
        if inside && exists && !out.contains(path) {
            out.push(path.clone());
        }
    }
    out
}

fn missing(policy: &SandboxPolicy, path: &Path) -> bool {
    let Err(error) = path.symlink_metadata() else {
        return false;
    };
    if policy.key_staging.as_deref() == Some(path) && error.kind() == std::io::ErrorKind::NotFound {
        let published = path.with_extension("");
        if policy.read_deny.contains(&published)
            && published.symlink_metadata().is_ok_and(|m| m.is_file())
        {
            return false;
        }
    }
    !policy.is_linked_setting(path)
}

/// The protected paths that existed inside the write roots when the session started.
#[derive(Debug, Default)]
pub struct Baseline {
    paths: Mutex<Option<Vec<PathBuf>>>,
}

impl Baseline {
    /// Records the existing protected paths of `policy`, once (the first call wins).
    pub fn record(&self, policy: &SandboxPolicy) {
        let mut paths = self.paths.lock().unwrap_or_else(PoisonError::into_inner);
        if paths.is_none() {
            *paths = Some(existing_protected(policy));
        }
    }

    /// The policy got more write roots: their existing protected paths are recorded too.
    pub fn extend(&self, policy: &SandboxPolicy) {
        let mut paths = self.paths.lock().unwrap_or_else(PoisonError::into_inner);
        let known = paths.get_or_insert_default();
        for path in existing_protected(policy) {
            if !known.contains(&path) {
                known.push(path);
            }
        }
    }

    /// `Err` naming the first recorded path that is missing now (records them first if that was
    /// not done yet).
    pub fn check(&self, policy: &SandboxPolicy) -> Result<(), SandboxError> {
        self.record(policy);
        let paths = self.paths.lock().unwrap_or_else(PoisonError::into_inner);
        let missing = paths.iter().flatten().find(|path| missing(policy, path));
        match missing {
            Some(path) => Err(SandboxError::ProtectedPathGone(path.clone())),
            None => Ok(()),
        }
    }
}
