//! Paths as the OS resolves them, and the protected ones of the guard (the program's own files,
//! the home secrets of the sandbox list).

use std::path::{Component, Path, PathBuf};

use super::{PathGuard, components_under};

/// `path` resolved against `cwd`, with symlinks followed for every existing prefix and `.`/`..`
/// applied in order (on Windows before any link is followed, as the system does); components that
/// do not exist yet are appended as they are.
pub fn resolve_path(path: &Path, cwd: &Path) -> PathBuf {
    resolve_links(path, cwd, |_, _| {})
}

/// The link's own directory entry, with its parent resolved as for a project walk.
pub(crate) fn link_entry(path: &Path) -> Option<PathBuf> {
    if !path.is_symlink() {
        return None;
    }
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

/// Protect both the names a walk encounters and the destinations of direct access.
pub(super) fn places(files: &[PathBuf], root: &Path) -> Vec<PathBuf> {
    let mut places = Vec::with_capacity(files.len());
    for file in files {
        let resolved = resolve_path(file, root);
        if !places.contains(&resolved) {
            places.push(resolved);
        }
        if let Some(entry) = link_entry(&root.join(file))
            && !places.contains(&entry)
        {
            places.push(entry);
        }
    }
    places
}

/// `path` with every name as the OS takes it: on Windows (`windows`) `X.xml.`, `X.xml ` and the
/// stream `X.xml::$DATA` are the file `X.xml`. A resolved path keeps such a name as it is typed.
pub(crate) fn opened(path: &Path, windows: bool) -> PathBuf {
    if !windows {
        return path.to_owned();
    }
    let names = path.components().map(|component| {
        let Component::Normal(typed) = component else {
            return component.as_os_str();
        };
        let file = typed.to_str().and_then(|name| name.split(':').next());
        let name = file.map(|name| super::os_name(name, true));
        name.filter(|name| !name.is_empty())
            .map_or(typed, std::ffi::OsStr::new)
    });
    names.collect()
}

/// `path` without `.` and `..` where the OS takes them out of the text before it looks at any link
/// (`windows`): `link\..\x` is `x` beside the link there. On Unix `..` is the directory above the one
/// the link leads to, and the path stays as it is.
fn without_dots(path: PathBuf, windows: bool) -> PathBuf {
    if !windows {
        return path;
    }
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            _ => out.push(component),
        }
    }
    out
}

/// [`resolve_path`], passing each prefix it replaces and the remaining path to `link`.
pub(crate) fn resolve_links(
    path: &Path,
    cwd: &Path,
    mut link: impl FnMut(&Path, &Path),
) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let joined = without_dots(joined, cfg!(windows));
    let mut out = PathBuf::new();
    let mut parts = joined.components();
    while let Some(component) = parts.next() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => {
                out.push(name);
                if let Ok(real) = std::fs::canonicalize(&out) {
                    if real != out {
                        link(&out, parts.as_path());
                    }
                    out = real;
                }
            }
        }
    }
    out
}

/// Explicit protected paths use the platform's case policy. Keep roots and drive prefixes.
pub(super) fn folded(path: &Path) -> PathBuf {
    if !super::PATHS_CASE_INSENSITIVE {
        return path.to_path_buf();
    }
    let mut out = PathBuf::new();
    for part in path.components() {
        if let Component::Normal(name) = part
            && let Some(name) = name.to_str()
        {
            let key = crate::names::protected_key(name, cfg!(windows));
            if !key.is_empty() {
                out.push(key.as_ref());
                continue;
            }
        }
        out.push(part);
    }
    out
}

impl PathGuard {
    /// `path` (absolute or relative to `cwd`) is a protected file or lies in a protected
    /// directory. Directory walkers do not enter such a directory.
    pub fn is_protected(&self, path: &Path, cwd: &Path) -> bool {
        self.resolve_protected(path, cwd).1
    }

    /// `path` resolved, and whether it is protected: where it lands, or a link on the way that
    /// lies in a protected place and leads out of it (`~/.kube/config` -> elsewhere).
    pub(super) fn resolve_protected(&self, path: &Path, cwd: &Path) -> (PathBuf, bool) {
        let mut links = Vec::new();
        let resolved = resolve_links(path, cwd, |link, _| links.push(link.to_path_buf()));
        let lands = self.in_copy(&resolved);
        let through = |link: &PathBuf| self.covers(link, lands || self.in_copy(link));
        let protected = self.covers(&resolved, lands) || links.iter().any(through);
        (resolved, protected)
    }

    /// The resolved `path` lies in the copy of the project this guard is for.
    fn in_copy(&self, path: &Path) -> bool {
        let copy = self.copy.as_deref();
        copy.is_some_and(|copy| components_under(path, copy).is_some())
    }

    /// `place` is a directory above the copy: the program's own directory, in which the copies lie
    /// (macOS and Windows: also that of the settings). As the sandbox does
    /// ([`crate::sandbox::SandboxPolicy::project_in_data_dir`]), it is closed around the copy only.
    /// This exemption compares the resolved paths directly.
    fn is_around_copy(&self, place: &Path) -> bool {
        let below = |copy: &Path| components_under(copy, place);
        let below = self.copy.as_deref().and_then(below);
        below.is_some_and(|rest| !rest.is_empty())
    }

    /// [`PathGuard::is_protected`] for the entries of a walk of the project root that follows no
    /// link, each given by its path below the root. No call of the file system, and only the
    /// places such a walk can meet are compared (in an ordinary project none), so it costs next
    /// to nothing on a big tree.
    pub fn walk_check(&self) -> impl Fn(&Path) -> bool + Send + Sync + 'static {
        let root = self.root.clone();
        let base = folded(&root);
        let in_copy = self.in_copy(&root);
        let places: Vec<PathBuf> = self
            .protected
            .iter()
            .filter(|place| !(in_copy && self.is_around_copy(place)))
            .map(|place| folded(place))
            .filter(|place| {
                components_under(place, &base).is_some() || components_under(&base, place).is_some()
            })
            .collect();
        move |below: &Path| {
            if places.is_empty() {
                return false;
            }
            let path = folded(&root.join(below));
            places
                .iter()
                .any(|place| components_under(&path, place).is_some())
        }
    }

    /// `path` lies in a protected place. `in_copy`: those around the copy do not count.
    fn covers(&self, path: &Path, in_copy: bool) -> bool {
        let path = folded(path);
        self.protected.iter().any(|place| {
            components_under(&path, &folded(place)).is_some()
                && !(in_copy && self.is_around_copy(place))
        })
    }
}

#[cfg(test)]
mod tests;
