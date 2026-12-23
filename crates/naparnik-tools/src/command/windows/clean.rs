//! `naparnik sandbox clean`: takes our entries off the access lists, and our integrity labels away.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::sandbox::windows::is_ours;
use naparnik_winsandbox::Rule;

use super::backend::{not_claimed, remove_stale, temp_base};
use super::records::Records;
use crate::command::windows_line::user_path;

/// What was done in one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cleaned {
    pub path: PathBuf,
    /// Files and directories that had entries of their own.
    pub changed: usize,
    /// The first path that could not be read or changed, and why; the record is kept then.
    pub failed: Option<(PathBuf, String)>,
    /// How many there were.
    pub failures: usize,
    /// The directory is not there any more (renamed, moved, a link in its place). Our entries may be
    /// on it under its new name, so the record is kept.
    pub missing: bool,
}

/// Takes our entries off `path` and every recorded directory in or around it; without `path`, off
/// every recorded one, and removes the temp directories of sessions that were killed. A directory
/// whose rights a session is handing out now is left as it is and said to have failed. `Err`: `path` does
/// not exist.
pub fn clean(data_dir: &Path, path: Option<&Path>) -> io::Result<Vec<Cleaned>> {
    let records = Records::of(data_dir);
    let recorded = records.all();
    let mut roots = recorded.clone();
    if let Some(path) = path {
        let path = fs::canonicalize(path)?;
        roots.retain(|root| root.starts_with(&path) || path.starts_with(root));
        if !roots.iter().any(|root| path.starts_with(root)) {
            roots.insert(0, path);
        }
    } else {
        remove_stale(&temp_base(data_dir));
    }
    // The copies code agents work in are ours, and we remove them ourselves.
    let own = fs::canonicalize(data_dir).ok();
    // What sessions that still run have set on their temp directories stays: they set it once.
    let temp = own.as_deref().map(temp_base);
    // All of them before the first is changed: one can lie in another.
    let locks: Vec<_> = roots
        .iter()
        .map(|root| (root.clone(), lock(&records, root)))
        .collect();
    let clean = |root: PathBuf| {
        if let Some(why) = in_use(&locks, &root) {
            return Some(untouched(&root, why));
        }
        let done = clean_tree(&root, recorded.contains(&root), temp.as_deref());
        let is_own = own.as_ref().is_some_and(|own| root.starts_with(own));
        if done.failed.is_none() && (!done.missing || is_own) {
            records.forget(&root);
        }
        (!done.missing || !is_own).then_some(done)
    };
    Ok(roots.into_iter().filter_map(clean).collect())
}

/// Keeps sessions from handing out rights in `root`. Does not wait: the user can start `clean` again.
fn lock(records: &Records, root: &Path) -> io::Result<[File; 2]> {
    let lock = |rule| records.lock(root, rule, Duration::ZERO);
    Ok([lock(Rule::Write)?, lock(Rule::Contents)?])
}

/// Why `root` cannot be cleaned now: it, one in it or one around it has no lock.
fn in_use(locks: &[(PathBuf, io::Result<[File; 2]>)], root: &Path) -> Option<String> {
    let near = |other: &Path| other.starts_with(root) || root.starts_with(other);
    locks.iter().find_map(|(other, lock)| {
        let error = lock.as_ref().err().filter(|_| near(other))?;
        Some(not_claimed(&user_path(other), error).to_string())
    })
}

/// Nothing was done in `root`.
fn untouched(root: &Path, why: String) -> Cleaned {
    let path = user_path(root);
    Cleaned {
        failed: Some((path.clone(), why)),
        path,
        changed: 0,
        failures: 1,
        missing: false,
    }
}

/// The root first: Windows then takes the inherited entries off everything below. The walk finds
/// what was set on the files themselves; links are not followed, and `skip` is left out. `recorded`:
/// see [`naparnik_winsandbox::remove`].
fn clean_tree(root: &Path, recorded: bool, skip: Option<&Path>) -> Cleaned {
    let is_missing = match fs::symlink_metadata(root) {
        Ok(meta) => meta.file_type().is_symlink(),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    };
    let mut out = Cleaned {
        path: user_path(root),
        changed: 0,
        failed: None,
        failures: 0,
        missing: is_missing,
    };
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        if Some(path.as_path()) == skip {
            continue;
        }
        match clean_one(&path, recorded, &mut stack) {
            Ok(changed) => out.changed += usize::from(changed),
            // Removed meanwhile.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                out.failures += 1;
                out.failed
                    .get_or_insert_with(|| (user_path(&path), e.to_string()));
            }
        }
    }
    out
}

/// Takes our entries off `path` itself and puts what is in it on `stack`, also when they stay.
fn clean_one(path: &Path, recorded: bool, stack: &mut Vec<PathBuf>) -> io::Result<bool> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(false);
    }
    let changed = naparnik_winsandbox::remove(path, &is_ours, recorded);
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            stack.push(entry?.path());
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use naparnik_core::sandbox::windows::root_sid;

    use super::*;

    /// While a session hands out rights in a directory, neither it nor one around it is cleaned; the
    /// lock stays that session's.
    #[test]
    fn nothing_is_cleaned_beside_a_session_that_hands_out_rights() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let (data, root) = (base.join("data"), base.join("root"));
        let inner = root.join("inner");
        fs::create_dir_all(&inner).unwrap();
        naparnik_winsandbox::apply(&root, &root_sid(&root), Rule::Write, false).unwrap();
        let records = Records::of(&data);
        let held = records.claim(&inner, Rule::Write, Duration::ZERO).unwrap();
        assert!(held.is_some());
        let done = clean(&data, Some(&root)).unwrap();
        assert_eq!(done.len(), 2, "{done:?}");
        let all_failed = done
            .iter()
            .all(|one| one.failed.is_some() && one.changed == 0);
        assert!(all_failed, "{done:?}");
        assert_eq!(records.all(), std::slice::from_ref(&inner), "still known");
        let again = records.lock(&inner, Rule::Write, Duration::ZERO);
        assert!(again.is_err(), "the lock is the same file");
        drop(held);
        let done = clean(&data, Some(&root)).unwrap();
        assert!(done.iter().all(|one| one.failed.is_none()), "{done:?}");
        assert!(done.iter().any(|one| one.changed > 0), "{done:?}");
        assert!(records.all().is_empty());
    }
}
