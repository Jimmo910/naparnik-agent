//! By-products of running tools (caches, installed packages, build output) in the copy of an agent.
//! A project without ignore rules would get them with the patch. So [`super::finish`] leaves out
//! those that are not in the base, unless a rule of Git for them says otherwise, and counts them.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::git::{Git, names};
use super::{Result, fields, utf8};

const DIRECTORIES: [&str; 5] = [
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "node_modules",
];

/// Only with [`TAG`] in it: other projects keep their own files under this name.
const BUILD: &str = "target";
const TAG: &str = "CACHEDIR.TAG";

/// What is left out of a patch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Litter {
    /// The number of files.
    pub files: usize,
    /// Where they are: directories of by-products, with a slash at the end, and single files.
    pub places: Vec<String>,
}

impl Litter {
    pub fn is_empty(&self) -> bool {
        self.files == 0
    }
}

/// Only for ignored destinations. Check the markers once per directory, even
/// when an environment has thousands of files. Unignored files still go through
/// the usual patch rules in [`take_out`].
pub(super) fn ignored_by_product<'a>(root: &Path) -> impl FnMut(&'a str) -> bool {
    let mut dirs = HashMap::new();
    move |path: &'a str| {
        Found::new(path, |dir| {
            *dirs.entry(dir).or_insert_with(|| {
                DIRECTORIES.contains(&name(dir))
                    || marker(root, dir, TAG)
                    || marker(root, dir, "pyvenv.cfg")
            })
        })
        .is_some()
    }
}

fn name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn marker(root: &Path, dir: &str, file: &str) -> bool {
    root.join(dir)
        .join(file)
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
}

fn is_directory_of_litter(root: &Path, dir: &str) -> bool {
    let name = name(dir);
    DIRECTORIES.contains(&name) || (name == BUILD && marker(root, dir, TAG))
}

/// A new file that is a by-product.
struct Found<'a> {
    path: &'a str,
    /// The outermost directory of by-products above it, or the file itself.
    place: &'a str,
}

impl<'a> Found<'a> {
    fn new(path: &'a str, mut by_product: impl FnMut(&'a str) -> bool) -> Option<Self> {
        let mut above = path.match_indices('/').map(|(at, _)| path.split_at(at).0);
        let dir = above.find(|dir| by_product(dir));
        let is_file = || path.ends_with(".pyc") || name(path) == ".DS_Store";
        let place = dir.or_else(|| is_file().then_some(path))?;
        Some(Self { path, place })
    }

    fn shown(&self) -> String {
        let slash = if self.place == self.path { "" } else { "/" };
        format!("{}{slash}", self.place)
    }
}

/// Those of `found`, and of their places, that an ignore rule of the project or the user names.
/// Such a file is staged all the same, so the rule wants it (`!keep.pyc`) or the agent forced it.
async fn ruled(git: &Git<'_>, found: &[Found<'_>]) -> Result<HashSet<String>> {
    let paths: HashSet<&str> = found.iter().flat_map(|f| [f.path, f.place]).collect();
    let args = ["check-ignore", "--no-index", "--verbose", "-z", "--stdin"];
    let rules = git.search(&args, &names(paths)).await?;
    // The file of the rule, the line, the rule, the path.
    let paths = fields(&rules).skip(3).step_by(4);
    let bare = |path: &str| path.trim_start_matches("./").to_owned();
    paths.map(|path| utf8(path).map(bare)).collect()
}

/// Takes the by-products that are not in `base` out of the index, which must be a copy
/// ([`super::copy_index`]) with everything staged.
pub(super) async fn take_out(git: &Git<'_>, base: &str) -> Result<Litter> {
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--diff-filter=A",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--ignore-submodules=none",
        base,
    ];
    let new = git.run(&args).await?;
    let new = fields(&new).map(utf8).collect::<Result<Vec<_>>>()?;
    let new = new.into_iter();
    let found =
        new.filter_map(|path| Found::new(path, |dir| is_directory_of_litter(&git.root, dir)));
    let mut found: Vec<Found<'_>> = found.collect();
    if found.is_empty() {
        return Ok(Litter::default());
    }
    let ruled = ruled(git, &found).await?;
    found.retain(|f| !ruled.contains(f.path) && !ruled.contains(f.place));
    let args = ["update-index", "--force-remove", "-z", "--stdin"];
    git.fed(&args, &names(found.iter().map(|f| f.path))).await?;
    // Git sorts by path: the files of a directory stand together.
    let mut places: Vec<String> = found.iter().map(Found::shown).collect();
    places.dedup();
    Ok(Litter {
        files: found.len(),
        places,
    })
}
