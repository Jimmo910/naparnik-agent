//! By-products of running tools (caches, installed packages, build output) in the copy of an agent.
//! A project without ignore rules would get them with the patch. So [`super::finish`] leaves out
//! those that are not in the base, unless a rule of Git for them says otherwise, and counts them.
use std::collections::HashSet;
use std::path::Path;

use super::git::{Git, names};
use super::{Error, Result, fields, utf8};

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

/// Bound the extra indexing work even in a copy full of build output.
const MAX_FILES: usize = 256;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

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

    /// After the patch is ready, check whether a deletion was a move into an ignored place.
    /// Only this last, disposable index sees the ignored files.
    pub(super) async fn check_moves(&mut self, mut git: Git<'_>, base: &str) -> Result<()> {
        let args = [
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ];
        let ignored = git.walk(&args).await?;
        let paths = self.candidates(&git.root, &ignored)?;
        if paths.is_empty() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let index = dir.path().join("index");
        std::fs::copy(git.index.as_ref().ok_or(Error::Ownership)?, &index)?;
        git.index = Some(index);
        let add = [
            "--literal-pathspecs",
            "add",
            "-f",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ];
        git.fed(&add, &names(paths.iter().copied())).await?;
        let diff = [
            "diff",
            "--cached",
            "-M",
            "--diff-filter=R",
            "--name-only",
            "-z",
            "--no-ext-diff",
            "--no-textconv",
            base,
        ];
        let moved = git.run(&diff).await?;
        for path in fields(&moved) {
            let path = utf8(path)?;
            if paths.contains(&path) {
                return Err(Error::Stranded(path.to_owned()));
            }
        }
        Ok(())
    }

    /// Report what did not fit. Never pass a directory (e.g. a nested repository) to add -f.
    fn candidates<'a>(&mut self, root: &Path, ignored: &'a [u8]) -> Result<Vec<&'a str>> {
        let mut paths = Vec::new();
        let mut remaining = MAX_BYTES;
        for raw in fields(ignored) {
            let path = utf8(raw)?;
            if Found::new(root, path).is_some() {
                continue;
            }
            if paths.len() < MAX_FILES && !path.ends_with('/') {
                let meta = root.join(path).symlink_metadata()?;
                if (meta.is_file() || meta.is_symlink()) && meta.len() <= remaining {
                    remaining -= meta.len();
                    paths.push(path);
                    continue;
                }
            }
            self.files += 1;
            self.places.push(path.to_owned());
        }
        Ok(paths)
    }
}

fn name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn is_directory_of_litter(root: &Path, dir: &str) -> bool {
    let name = name(dir);
    let is_build = || {
        let tag = root.join(dir).join(TAG).symlink_metadata();
        name == BUILD && tag.is_ok_and(|meta| meta.is_file())
    };
    DIRECTORIES.contains(&name) || is_build()
}

/// A new file that is a by-product.
struct Found<'a> {
    path: &'a str,
    /// The outermost directory of by-products above it, or the file itself.
    place: &'a str,
}

impl<'a> Found<'a> {
    fn new(root: &Path, path: &'a str) -> Option<Self> {
        let mut above = path.match_indices('/').map(|(at, _)| path.split_at(at).0);
        let dir = above.find(|dir| is_directory_of_litter(root, dir));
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
    let found = new.filter_map(|path| Found::new(&git.root, path));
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
