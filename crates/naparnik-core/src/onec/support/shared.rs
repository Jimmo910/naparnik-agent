//! Logical names of edited files in collections that share directories.

mod walk;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use super::places::{METADATA_DIRS, is_named};
use super::{LINK_STEPS, Support, SupportLock, occupied};

const MAX_NAMES: usize = 50_000;

/// File types stored in Configurator dumps and EDT sources, including templates and resources.
fn dump_file(file: &Path) -> bool {
    const EXTENSIONS: &[&str] = &[
        "addin", "aindex", "axdt", "bin", "bmp", "bsl", "cai", "cmi", "css", "dcs", "dcsat",
        "dcsc", "dcss", "dcssca", "distr", "form", "geo", "geos", "gif", "grs", "grsx", "hpwa",
        "htm", "html", "htmldoc", "ico", "jpeg", "jpg", "js", "json", "mdo", "mxl", "mxlx",
        "oform", "png", "pnrs", "rights", "rtf", "scc", "schedule", "scheme", "style", "svg",
        "txt", "wsdl", "xdto", "xml", "xsd", "xsl", "xslt", "zip",
    ];
    EXTENSIONS.iter().any(|ext| is_named(file.extension(), ext))
}

/// Shared by the agents that use this version of the support file.
#[derive(Debug, Default)]
pub(super) struct Cache(Mutex<Option<Index>>);

/// A link is stored under its destination, with its real parent. This lets us recover
/// all names through a linked collection without listing it once per spelling.
#[derive(Debug, Default)]
struct Index {
    links: HashMap<PathBuf, Vec<PathBuf>>,
}

impl SupportLock {
    pub(super) fn shared_objects(
        &self,
        inputs: &BTreeSet<PathBuf>,
        files: &[PathBuf],
        unlisted: &[PathBuf],
        canonical: impl Fn(&Path) -> io::Result<PathBuf>,
    ) -> Result<BTreeSet<PathBuf>, PathBuf> {
        let mut roots = HashSet::new();
        let mut found = BTreeSet::new();
        let search_all = !unlisted.is_empty() || files.iter().any(|file| dump_file(file));
        for input in inputs {
            let Some(dir) = input.parent().and_then(Path::parent) else {
                continue;
            };
            if !occupied(input) {
                continue;
            }
            // Resolve the root only. The name of the support file selects its format.
            let real = canonical(dir);
            let root = real.as_deref().unwrap_or(dir);
            if roots.contains(root) {
                continue;
            }
            let suffix = input.strip_prefix(dir).map_err(|_| dir.to_owned())?;
            let key = root.join(suffix);
            let in_dump = |path: &Path| path.starts_with(root) || path.starts_with(dir);
            let inside = files.iter().any(|p| in_dump(p));
            if !search_all && !inside && !self.reached(&key, root, files) {
                continue;
            }
            if *self.support(&key) == Support::Absent {
                continue;
            }
            if let Some(failed) = unlisted.iter().find(|p| inside || in_dump(p)) {
                return Err(failed.clone());
            }
            roots.insert(root.to_owned());
            let cache = {
                let mut memory = self.memory();
                Arc::clone(memory.data.maps.entry(key).or_default())
            };
            cache.collect(root, files, unlisted, &mut found, || {
                self.directory_map(root, &canonical)
            })?;
        }
        Ok(found)
    }

    /// For other file types use known destinations or a direct collection link.
    fn reached(&self, input: &Path, root: &Path, files: &[PathBuf]) -> bool {
        let cache = self.memory().data.maps.get(input).cloned();
        if let Some(cache) = cache
            && let Ok(index) = cache.0.try_lock()
            && let Some(index) = &*index
        {
            return files.iter().any(|file| index.covers(file));
        }
        files.iter().any(|file| {
            file.ancestors().any(super::object_link) && in_linked_collection(root, file)
        })
    }
}

/// A path may start at the real collection outside the dump. Compare the known
/// collection names directly, without enumerating any directory.
fn in_linked_collection(root: &Path, file: &Path) -> bool {
    METADATA_DIRS.iter().any(|name| {
        root.join(name)
            .canonicalize()
            .is_ok_and(|target| file.starts_with(target))
    })
}

impl Cache {
    fn collect(
        &self,
        root: &Path,
        files: &[PathBuf],
        unlisted: &[PathBuf],
        found: &mut BTreeSet<PathBuf>,
        build: impl FnOnce() -> Result<Index, PathBuf>,
    ) -> Result<(), PathBuf> {
        let mut stored = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // A link to an unlisted directory may have appeared since the last walk.
        if !unlisted.is_empty() {
            *stored = None;
        }
        let index = match &*stored {
            Some(index) => index,
            None => stored.insert(build()?),
        };
        for dir in unlisted {
            if index.covers(dir) || in_linked_collection(root, dir) {
                return Err(dir.clone());
            }
        }
        for file in files {
            let mut names = BTreeSet::new();
            index.expand(file, &mut Vec::new(), &mut names)?;
            found.extend(names.into_iter().filter(|p| p.starts_with(root)));
        }
        Ok(())
    }
}

impl Index {
    fn covers(&self, path: &Path) -> bool {
        path.ancestors().any(|p| self.links.contains_key(p))
    }

    /// Replace each real prefix by its names, then look for names of its parent.
    /// A link to a description file matches the whole path.
    fn expand(
        &self,
        file: &Path,
        branch: &mut Vec<PathBuf>,
        names: &mut BTreeSet<PathBuf>,
    ) -> Result<(), PathBuf> {
        for target in file.ancestors() {
            let Some(links) = self.links.get(target) else {
                continue;
            };
            if branch.iter().any(|dir| dir == target) {
                continue;
            }
            if branch.len() >= LINK_STEPS {
                return Err(target.to_owned());
            }
            branch.push(target.to_owned());
            let rest = file.strip_prefix(target).unwrap_or(Path::new(""));
            for link in links {
                let mut name = link.clone();
                if !rest.as_os_str().is_empty() {
                    name.push(rest);
                }
                if names.insert(name.clone()) {
                    if names.len() > MAX_NAMES {
                        return Err(target.to_owned());
                    }
                    self.expand(&name, branch, names)?;
                }
            }
            branch.pop();
        }
        Ok(())
    }
}
