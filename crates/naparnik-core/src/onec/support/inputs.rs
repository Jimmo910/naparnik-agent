//! The files a dump reads for its support state.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use super::{EXT, SUPPORT_FILE, Support, SupportLock, edt, occupied};
use crate::names::file_key;
use crate::onec::{CONFIGURATION_XML, EDT_PROJECT_FILE, ProbeLimits, RealFs, classify, probe};
use crate::permissions::resolve_path;

#[derive(Debug, Default)]
pub(super) struct Roots {
    dirs: BTreeSet<PathBuf>,
    complete: bool,
}

fn probe_roots(dir: &Path, fs: &mut RealFs) -> Roots {
    let listing = probe(fs, &ProbeLimits::default());
    let report = classify(&listing);
    let mut dirs: BTreeSet<_> = report
        .roots()
        .iter()
        .map(|root| dir.join(root.source_dir()))
        .collect();
    // Descriptor names also identify the places to check. Keep the probe's read policy.
    for listed in listing.dirs {
        for entry in listed.entries {
            if entry.name.eq_ignore_ascii_case(CONFIGURATION_XML) {
                dirs.insert(dir.join(&listed.path));
            } else if entry.name.eq_ignore_ascii_case(EDT_PROJECT_FILE) {
                dirs.insert(dir.join(&listed.path).join("src"));
            }
        }
    }
    Roots {
        dirs,
        complete: !fs.incomplete,
    }
}

impl SupportLock {
    pub(super) fn remember_input(&self, path: &Path) {
        self.memory().inputs.insert(path.to_owned());
    }

    /// Remember a successful probe independently of the parsed support files.
    fn include_roots(
        &self,
        dir: &Path,
        dirs: &mut BTreeSet<PathBuf>,
        discover: impl FnOnce(&Path) -> Roots,
    ) {
        dirs.insert(dir.to_owned());
        dirs.insert(dir.join("src"));
        let cache = || {
            self.probed_roots
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        if let Some(roots) = cache().get(dir).filter(|r| r.complete) {
            dirs.extend(roots.dirs.iter().cloned());
            return;
        }
        // Agents share the cache. Keep directory access outside the critical section.
        let found = discover(dir);
        let mut probed = cache();
        let roots = probed.entry(dir.to_owned()).or_default();
        roots.dirs.extend(found.dirs);
        roots.complete |= found.complete;
        dirs.extend(roots.dirs.iter().cloned());
    }

    /// Match the edit targets to the support files of the known dumps.
    pub(super) fn linked_inputs(
        &self,
        project: &Path,
        files: &[PathBuf],
        roots: &[PathBuf],
        added: &[PathBuf],
    ) -> Vec<PathBuf> {
        let mut dirs = BTreeSet::new();
        let discover = |dir: &Path| probe_roots(dir, &mut RealFs::new(dir));
        self.include_roots(project, &mut dirs, discover);
        dirs.extend(roots.iter().cloned());
        for dir in added {
            self.include_roots(dir, &mut dirs, discover);
        }
        for file in files {
            dirs.extend(file.ancestors().skip(1).map(Path::to_owned));
        }
        let mut inputs = self.memory().inputs.clone();
        for dir in dirs {
            let edt = dir.join("Configuration");
            inputs.insert(dir.join(EXT).join(SUPPORT_FILE));
            inputs.insert(edt.join(edt::DISTR));
            inputs.insert(edt.join(SUPPORT_FILE));
        }
        let targets: HashSet<_> = files.iter().map(PathBuf::as_path).collect();
        let missing: HashSet<_> = files
            .iter()
            .filter(|p| !p.exists())
            .map(|p| folded(p))
            .collect();
        let matches = |target: PathBuf| {
            targets.contains(target.as_path())
                || (!missing.is_empty() && !target.exists() && missing.contains(&folded(&target)))
        };
        inputs
            .into_iter()
            .filter(|path| !targets.contains(path.as_path()))
            .filter(|path| source(path).is_some_and(matches))
            .collect()
    }

    /// Metadata queries use a support file within its own dump, also for a cached answer.
    pub(super) fn support_for_metadata(&self, root: &Path, path: &Path) -> Arc<Support> {
        self.remember_input(path);
        self.metadata_with(root, path, Path::canonicalize)
    }

    pub(super) fn metadata_with(
        &self,
        root: &Path,
        path: &Path,
        canonical: impl Fn(&Path) -> io::Result<PathBuf>,
    ) -> Arc<Support> {
        let source = canonical(path);
        if let Err(error) = &source
            && error.kind() == io::ErrorKind::NotFound
            && !occupied(path)
        {
            return Arc::new(Support::Absent);
        }
        match (source, canonical(root)) {
            (Ok(source), Ok(dir)) if source.starts_with(&dir) => self.support_at(path, &source),
            #[cfg(windows)]
            (Err(_), _) | (_, Err(_)) if plain_input(root, path) => self.support_at(path, path),
            _ => Arc::new(Support::Unknown),
        }
    }
}

#[cfg(test)]
mod tests;

/// Compare future names component by component, keeping non-Unicode names intact.
fn folded(path: &Path) -> Vec<OsString> {
    path.iter()
        .map(|name| match name.to_str() {
            Some(name) => OsString::from(file_key(name)),
            None => name.to_owned(),
        })
        .collect()
}

fn source(path: &Path) -> Option<PathBuf> {
    let dir = path.parent()?;
    if !dir.is_dir() && dir.read_link().is_err() {
        return None;
    }
    if let Ok(target) = path.canonicalize() {
        return Some(target);
    }
    if let Ok(parent) = dir.canonicalize()
        && !path.is_symlink()
    {
        return Some(parent.join(path.file_name()?));
    }
    future_source(path, dir)
}

/// Follow both directory and file links when the final name is still to be created.
fn future_source(path: &Path, dir: &Path) -> Option<PathBuf> {
    let mut path = path.to_owned();
    for _ in 0..super::LINK_STEPS {
        let link = path
            .ancestors()
            .find_map(|p| p.read_link().ok().map(|to| (p, to)));
        let Some((link, to)) = link else {
            return Some(resolve_path(&path, dir));
        };
        let mut next = link.parent()?.join(to);
        if path != link {
            next.push(path.strip_prefix(link).ok()?);
        }
        path = next;
    }
    None
}

/// Some Windows volumes supply file attributes but no canonical names. Verify each
/// component below the dump using the attributes of the entry itself.
#[cfg(windows)]
fn plain_input(root: &Path, path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    use std::path::Component;

    const REPARSE_POINT: u32 = 0x400;
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut entry = root.to_owned();
    relative.components().all(|part| {
        let Component::Normal(name) = part else {
            return false;
        };
        entry.push(name);
        entry
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_attributes() & REPARSE_POINT == 0)
    })
}
