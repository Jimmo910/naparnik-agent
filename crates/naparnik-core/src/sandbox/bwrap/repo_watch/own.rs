//! The user's own repositories, known by [`Id`] and not by path: a command can move one to where a
//! repository of its own was, or put one of them in the place of another.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::renames::{Id, id_at};
use super::{ADDED, Snapshot};
use crate::sandbox::git_config::{self, Findings};

/// What the watch knows of the user's repositories.
#[derive(Debug, Default)]
pub(super) struct Own {
    /// Each `.git` entry or bare directory with its findings ([`relative`]) when a command started.
    repos: BTreeMap<Id, BTreeSet<String>>,
    /// Where they stood when the running commands started.
    places: BTreeMap<PathBuf, Id>,
    /// Their files of [`ADDED`] then: the git directory and the file.
    files: BTreeSet<(Id, Id)>,
}

impl Own {
    /// No command runs: the places and files are taken anew by [`Self::learn`]. The repositories
    /// stay known, also one that is out of sight now.
    pub(super) fn forget_places(&mut self) {
        self.places.clear();
        self.files.clear();
    }

    /// The repositories of `snapshot` are the user's, but for the `strange` locations.
    pub(super) fn learn(&mut self, snapshot: &Snapshot, strange: impl Fn(&Path) -> bool) {
        let mut repos: BTreeMap<Id, BTreeSet<String>> = BTreeMap::new();
        for (location, findings) in snapshot.iter().filter(|(at, _)| !strange(at)) {
            let Some(id) = id_at(location) else {
                continue;
            };
            // A `.git` file with hard links has more than one place.
            let known = repos.entry(id).or_default();
            known.extend(relative(location, findings));
            self.places.insert(location.clone(), id);
            self.files.extend(added_files(location));
        }
        self.repos.extend(repos);
    }

    /// `id` is a repository of the user's.
    pub(super) fn has(&self, id: Option<Id>) -> bool {
        id.is_some_and(|id| self.repos.contains_key(&id))
    }

    /// `file` is a file of [`ADDED`] that the user's git directory `dir` had.
    pub(super) fn has_file(&self, dir: Option<Id>, file: Option<Id>) -> bool {
        dir.zip(file).is_some_and(|pair| self.files.contains(&pair))
    }

    /// Another repository of the user's stands at `location` than when the command started.
    pub(super) fn is_replaced(&self, location: &Path) -> bool {
        let now = id_at(location);
        let then = self.places.get(location);
        then.is_some_and(|then| now != Some(*then)) && self.has(now)
    }

    /// The repository `id`, now at `location` with `findings`, is the user's and has none that it
    /// did not have when the command started.
    pub(super) fn is_unchanged(
        &self,
        id: Option<Id>,
        location: &Path,
        findings: &Findings,
    ) -> bool {
        let known = id.and_then(|id| self.repos.get(&id));
        known.is_some_and(|known| relative(location, findings).is_subset(known))
    }
}

/// The keys of `findings` without the path of the git directory in front: the same wherever the
/// repository stands.
fn relative(location: &Path, findings: &Findings) -> BTreeSet<String> {
    let git_dir = git_config::git_dir_of(location);
    let base = git_dir.as_deref().unwrap_or(location).display().to_string();
    let keys = findings.keys();
    keys.map(|key| key.strip_prefix(&base).unwrap_or(key).to_owned())
        .collect()
}

/// The files of [`ADDED`] in the git directory of `location`, for [`Own::files`].
fn added_files(location: &Path) -> Vec<(Id, Id)> {
    let Some(dir) = git_config::git_dir_of(location) else {
        return Vec::new();
    };
    let files = ADDED.iter().filter_map(|name| id_at(&dir.join(name)));
    id_at(&dir)
        .map(|dir| files.map(|file| (dir, file)).collect())
        .unwrap_or_default()
}
