//! Edits of objects locked by vendor support ([`crate::onec::support`]): asked about in every mode,
//! whatever the rules and the confirmations switch allow; a refusal of the policy stands.

use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use super::{State, Stop};
use crate::config::SupportMode;
use crate::engine::PreambleSource;
use crate::onec::support::text::{ownership_unknown, vendor_lock};
use crate::onec::support::{LockedObject, SupportLock, object_link};
use crate::permissions::protected::{opened, resolve_links};
use crate::permissions::{PolicyDecision, resolve_path};
use crate::refusal::{DenyReason, Note};
use crate::{model_text, text};

/// What the files of an edit are at one moment.
#[derive(Debug, Default)]
pub(super) struct Seen {
    /// The files the OS would open, with the links followed.
    pub(super) targets: Vec<PathBuf>,
    /// The locked objects they belong to, without those the user agreed to change.
    pub(super) locked: Vec<LockedObject>,
}

/// Name in the dump at this link. A parent step across a link belongs to the destination.
fn owner_path(link: &Path, rest: &Path) -> Option<PathBuf> {
    let mut path = link.to_owned();
    for part in rest.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if path == link || path.is_symlink() {
                    return None;
                }
                path.pop();
            }
            Component::Normal(name) => {
                path.push(name);
                if !path.is_symlink()
                    && let Ok(real) = path.canonicalize()
                    && let Some(actual) = real.file_name()
                {
                    path.set_file_name(actual);
                }
            }
            _ => return None,
        }
    }
    Some(path)
}

fn short_name(name: &str) -> bool {
    cfg!(windows) && name.contains('~')
}

/// Collect the names of objects sharing a directory, including Windows junctions.
fn junction_names(link: &Path, to: &Path) -> Option<Vec<PathBuf>> {
    let name = link.file_name()?.to_string_lossy();
    let object = object_link(link);
    let short = short_name(&name);
    if !object && !short {
        return Some(vec![link.to_owned()]);
    }
    let target = link.canonicalize().ok();
    let mut found = if short {
        Vec::new()
    } else {
        vec![link.to_owned()]
    };
    for entry in link.parent()?.read_dir().ok()? {
        let path = entry.ok()?.path();
        if !object
            && path
                .file_name()?
                .to_string_lossy()
                .eq_ignore_ascii_case(&name)
        {
            return Some(vec![path]);
        }
        if (short || path != link)
            && path.read_link().is_ok_and(|other| {
                other == to || target.is_some() && path.canonicalize().ok() == target
            })
        {
            found.push(path);
        }
    }
    (!found.is_empty()).then_some(found)
}

#[derive(Default)]
struct Names {
    paths: Vec<PathBuf>,
    unlisted: Vec<PathBuf>,
}

fn owner_names(
    link: &Path,
    to: &Path,
    support: &SupportLock,
    names: &mut Names,
) -> Option<Vec<PathBuf>> {
    if support.mode() == SupportMode::Off {
        return Some(Vec::new());
    }
    junction_names(link, to).or_else(|| {
        let name = link.file_name()?.to_string_lossy();
        let dir = link.parent()?;
        names
            .unlisted
            .push(dir.canonicalize().unwrap_or_else(|_| dir.to_owned()));
        (!short_name(&name)).then(|| vec![link.to_owned()])
    })
}

/// Expand one link per pass, including links in the path it names. Ordinary name
/// normalization (case, Windows short names) already gives the object's spelling.
fn edit_target(
    file: &Path,
    cwd: &Path,
    other: &mut Names,
    support: &SupportLock,
) -> Option<PathBuf> {
    let mut path = opened(file, cfg!(windows));
    for _ in 0..crate::onec::support::LINK_STEPS {
        let mut next = None;
        let target = resolve_links(&path, cwd, |link, rest| {
            if next.is_none()
                && let Ok(to) = link.read_link()
                && let Some(dir) = link.parent()
            {
                next = Some((
                    link.to_owned(),
                    rest.to_owned(),
                    dir.join(&to).join(rest),
                    to,
                ));
            }
        });
        let Some((link, rest, expanded, to)) = next else {
            return Some(target);
        };
        for link in owner_names(&link, &to, support, other)? {
            if let Some(name) = owner_path(&link, &rest)
                && !other.paths.contains(&name)
            {
                other.paths.push(name);
            }
        }
        path = expanded;
    }
    None
}

type Inspection = Result<Seen, (String, String)>;

fn unknown_path() -> (String, String) {
    (
        model_text::EDIT_PATH_UNKNOWN.into(),
        text::EDIT_PATH_UNKNOWN.into(),
    )
}

impl State {
    fn dump_dirs(&self, project: &Path) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let PreambleSource::Build { facts, .. } = &self.config.preamble {
            dirs.extend(
                facts
                    .onec_roots
                    .iter()
                    .map(|root| project.join(root.source_dir())),
            );
        }
        dirs
    }

    pub(super) async fn look_at(&mut self, files: Vec<PathBuf>) -> Result<Inspection, Stop> {
        if files.is_empty() {
            return Ok(Ok(Seen::default()));
        }
        let (support, cwd) = (Arc::clone(&self.config.support), self.config.cwd.clone());
        let project = cwd.join(&self.config.project_root);
        let dirs = self.dump_dirs(&project);
        let added = self.policy.guard().extra_roots().to_vec();
        let check = tokio::task::spawn_blocking(move || {
            let root = resolve_path(&project, &cwd);
            let mut other = Names::default();
            let targets = files
                .iter()
                .map(|file| edit_target(file, &cwd, &mut other, &support));
            let Some(mut paths) = targets.collect::<Option<Vec<_>>>() else {
                return Err(other
                    .unlisted
                    .last()
                    .map_or_else(unknown_path, |dir| ownership_unknown(dir, &root)));
            };
            paths.extend(other.paths);
            let checked = support
                .check_in(&root, &paths, &dirs, &added, &other.unlisted)
                .map_err(|dir| ownership_unknown(&dir, &root))?;
            // Only the resolved targets take part in the comparison before writing.
            paths.truncate(files.len());
            Ok((paths, checked))
        });
        let (targets, checked) = match self.race(check).await? {
            Ok(Ok(found)) => found,
            Ok(Err(reason)) => return Ok(Err(reason)),
            Err(_) => return Ok(Err(unknown_path())),
        };
        for warning in checked.warnings {
            self.warn(warning);
        }
        Ok(Ok(Seen {
            targets,
            locked: checked.locked,
        }))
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

#[cfg(all(test, unix))]
#[test]
fn a_chain_of_directory_names_keeps_the_owner_of_the_module() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let module = root.join("Catalogs/Stock/Ext");
    std::fs::create_dir_all(module.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(".", root.join("here")).unwrap();
    std::os::unix::fs::symlink(&root, &module).unwrap();
    let path = PathBuf::from("here/".repeat(41)).join("Catalogs/Stock/Ext/Module.bsl");
    let mut names = Names::default();
    let target = edit_target(&path, &root, &mut names, &SupportLock::default());
    assert!(names.paths.contains(&module.join("Module.bsl")));
    assert_eq!(target, Some(root.join("Module.bsl")));
}

#[cfg(all(test, unix))]
#[test]
fn a_full_link_name_stays_with_the_listed_names() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let dir = root.join("Catalogs");
    std::fs::create_dir(&dir).unwrap();
    let to = Path::new("../shared");
    let link = dir.join("Stock");
    let other = dir.join("Products");
    std::os::unix::fs::symlink(to, &other).unwrap();
    let names = junction_names(&link, to).unwrap();
    assert!(names.contains(&link));
    assert!(names.contains(&other));
}

#[cfg(all(test, unix))]
#[test]
fn object_links_can_use_relative_and_absolute_names() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let shared = root.join("shared");
    let catalogs = root.join("Catalogs");
    std::fs::create_dir(&catalogs).unwrap();
    std::fs::create_dir(&shared).unwrap();
    std::os::unix::fs::symlink("../shared", catalogs.join("Stock")).unwrap();
    std::os::unix::fs::symlink(&shared, catalogs.join("Products")).unwrap();
    let mut names = Names::default();
    let path = Path::new("Catalogs/Stock/file");
    let target = edit_target(path, &root, &mut names, &SupportLock::default());
    assert_eq!(target, Some(shared.join("file")));
    names.paths.sort();
    assert_eq!(
        names.paths,
        [catalogs.join("Products/file"), catalogs.join("Stock/file")]
    );
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_object_name_comes_from_the_junction_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join("shared");
        std::fs::create_dir(&target).unwrap();
        let link = dir.join("StockLocations");
        naparnik_testkit::link_dir(&target, &link).unwrap();
        let to = link.read_link().unwrap();
        let short = dir.join("STOCKL~1");
        assert_eq!(
            junction_names(&short, &to).unwrap(),
            std::slice::from_ref(&link)
        );
        let second = dir.join("StockLedger");
        naparnik_testkit::link_dir(&target, &second).unwrap();
        let mut names = junction_names(&short, &to).unwrap();
        names.sort();
        assert_eq!(names, [second, link]);
        let literal = dir.join("stock~archive");
        naparnik_testkit::link_dir(&target, &literal).unwrap();
        assert_eq!(junction_names(&literal, &to).unwrap(), [literal]);
    }

    #[test]
    fn normalizing_a_directory_name_produces_one_owner_path() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let dir = root.join("Catalogs/StockLocations");
        std::fs::create_dir_all(&dir).unwrap();
        let mut other = Names::default();
        let path = Path::new("Catalogs/stocklocations/file");
        let target = edit_target(path, &root, &mut other, &SupportLock::default());
        assert_eq!(target, Some(dir.join("file")));
        assert!(other.paths.is_empty(), "{:?}", other.paths);
    }
}
