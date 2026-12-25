//! The submodules of a project and of the copy of an agent. A patch cannot carry them: `git apply`
//! takes a changed commit of a submodule, ends with success and leaves the submodule as it was. So
//! [`super::finish`] leaves them out of the patch and names those that have changed. And Git must
//! not look into them on its own: it would run by their settings.
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::{fmt, fs};

use tokio_util::sync::CancellationToken;

use super::git::{Git, Program, names};
use super::named::{changes, is_hidden, is_submodule, open_copy};
use super::{Error, Result, fields, utf8};

/// The file that describes the submodules. Its change goes with theirs.
const LIST: &str = ".gitmodules";

/// Files, directories or lines of Git named in an error.
const NAMED: usize = 10;

/// The index with the flags of its entries.
const INDEX: [&str; 4] = ["ls-files", "-v", "--stage", "-z"];

#[derive(Clone)]
pub(super) struct Submodule {
    path: String,
    commit: String,
    /// Skip-worktree: a sparse checkout has no directory for it.
    skipped: bool,
}

impl Submodule {
    /// From its line of [`INDEX`].
    fn parse(line: &[u8]) -> Result<Self> {
        let invalid = || Error::Git("invalid ls-files".into());
        let (about, path) = utf8(line)?.split_once('\t').ok_or_else(invalid)?;
        Ok(Self {
            path: path.to_owned(),
            commit: about.split(' ').nth(2).ok_or_else(invalid)?.to_owned(),
            skipped: about.starts_with(['S', 's']),
        })
    }
}

/// The submodules in what [`INDEX`] printed.
fn links(index: &[u8]) -> Result<Vec<Submodule>> {
    let lines = fields(index).filter(|line| is_submodule(line));
    lines.map(Submodule::parse).collect()
}

fn is_directory(place: &Path) -> bool {
    place.symlink_metadata().is_ok_and(|meta| meta.is_dir())
}

/// Whether a submodule is checked out at `place`.
fn is_checkout(place: &Path) -> bool {
    is_directory(place) && place.join(".git").symlink_metadata().is_ok()
}

/// Whether something else stands at the `place` of a submodule: a file, a link, a directory of
/// ordinary files. The directory of a submodule that is not checked out is empty.
fn is_replaced(place: &Path) -> bool {
    if !is_directory(place) {
        return place.symlink_metadata().is_ok();
    }
    let is_empty = fs::read_dir(place).is_ok_and(|mut entries| entries.next().is_none());
    !is_empty && !is_checkout(place)
}

/// Sets `option` of `update-index` for `submodules`. Their names are the input: all of them could
/// be too long for a command line.
async fn update(git: &Git<'_>, option: &str, submodules: &[Submodule]) -> Result<()> {
    if submodules.is_empty() {
        return Ok(());
    }
    let paths = names(submodules.iter().map(|s| s.path.as_str()));
    let args = ["update-index", option, "-z", "--stdin"];
    git.fed(&args, &paths).await.map(|_| ())
}

/// Git takes such a submodule for unchanged and does not look into it.
const PASS_BY: &str = "--assume-unchanged";

/// Git does not look into the checked-out submodules any more. Its index must be a copy
/// ([`super::copy_index`]).
pub(super) async fn pass_by(git: &Git<'_>) -> Result<()> {
    let mut submodules = links(&git.run(&INDEX).await?)?;
    submodules.retain(|submodule| is_checkout(&git.root.join(&submodule.path)));
    update(git, PASS_BY, &submodules).await
}

/// Stages everything but the submodules in the copy of the index, and gives these. What stands in
/// the place of one is staged like any file.
pub(super) async fn stage_the_rest(git: &Git<'_>) -> Result<Vec<Submodule>> {
    let submodules = links(&git.run(&INDEX).await?)?;
    let (replaced, submodules): (Vec<_>, Vec<_>) = submodules
        .into_iter()
        .partition(|submodule| is_replaced(&git.root.join(&submodule.path)));
    update(git, "--force-remove", &replaced).await?;
    update(git, PASS_BY, &submodules).await?;
    // Git goes on after a directory that it cannot add and fails at the end: its message has all
    // of them.
    let added = git.run(&["add", "-A", "--ignore-errors", "--", "."]).await;
    added.map_err(naming_nested)?;
    Ok(submodules)
}

/// The error of `git add` with the directories of nested repositories when they are the cause.
/// Otherwise its message, cut short when it is long.
pub(super) fn naming_nested(error: Error) -> Error {
    match error {
        Error::Git(message) => match Nested::in_message(&message) {
            Some(nested) => Error::Nested(nested),
            None => Error::Git(shortened(message)),
        },
        other => other,
    }
}

/// `git add` has a line or two for each file that it cannot add. Of a long `message` these are the
/// first lines and how many more there are. The causes go first: before them may be many warnings.
fn shortened(message: String) -> String {
    let count = message.lines().count();
    if count <= NAMED {
        return message;
    }
    let is_cause = |line: &&str| line.starts_with("error: ") || line.starts_with("fatal: ");
    let (mut lines, others): (Vec<&str>, Vec<&str>) = message.lines().partition(is_cause);
    lines.extend(others);
    lines.truncate(NAMED);
    format!("{}\n... more lines: {}", lines.join("\n"), count - NAMED)
}

/// The directories of [`Error::Nested`]: the first of them, and how many there are besides. It is
/// written as the text for the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nested {
    pub shown: Vec<String>,
    pub more: usize,
}

impl Nested {
    /// The directories that `git add` refuses in `message` as repositories without a commit.
    fn in_message(message: &str) -> Option<Self> {
        let mut found = message.lines().filter_map(refused_directory);
        let shown: Vec<String> = found.by_ref().take(NAMED).collect();
        let more = found.count();
        (!shown.is_empty()).then_some(Self { shown, more })
    }
}

/// The directory in a `line` of `git add` about a repository without a commit.
fn refused_directory(line: &str) -> Option<String> {
    let name = line.strip_prefix("error: '")?;
    let name = name.strip_suffix("' does not have a commit checked out")?;
    Some(name.trim_end_matches('/').to_owned())
}

impl fmt::Display for Nested {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let ([only], 0) = (self.shown.as_slice(), self.more) {
            return write!(
                out,
                "the directory {only} has a nested .git that is broken or has no commits, so Git \
                 cannot put it into the patch; {only}/.git has to be removed or repaired in the copy"
            );
        }
        write!(
            out,
            "these directories have a nested .git that is broken or has no commits, so Git cannot \
             put them into the patch: {}",
            self.shown.join(", ")
        )?;
        if self.more > 0 {
            write!(out, ", and {} more", self.more)?;
        }
        out.write_str("; the .git of each of them has to be removed or repaired in the copy")
    }
}

/// What is not in the patch of an agent.
#[derive(Default)]
pub(super) struct LeftOut {
    /// Submodules, and [`LIST`] with them when it differs.
    submodules: Vec<String>,
    /// Ordinary files in the place of a submodule.
    files: Vec<String>,
}

impl LeftOut {
    pub(super) fn names(self) -> Vec<String> {
        [self.submodules, self.files].concat()
    }

    /// The arguments that keep all of it out of a diff.
    pub(super) fn pathspecs(&self) -> Vec<String> {
        let mut args = vec!["--".to_owned(), ".".to_owned()];
        let except = |path: &String| format!(":(exclude,literal){path}");
        args.extend(self.submodules.iter().map(except));
        args
    }
}

/// The submodules that are not what they are in `base`, with the files in their place. `known` are
/// those of [`stage_the_rest`].
pub(super) async fn left_out(
    git: &Git<'_>,
    base: &str,
    known: &[Submodule],
    cancel: &CancellationToken,
) -> Result<LeftOut> {
    let staged = staged(git, base).await?;
    let (links, others): (Vec<_>, Vec<_>) = staged.into_iter().partition(|entry| entry.is_link);
    let mut submodules: Vec<String> = links.into_iter().map(|entry| entry.path).collect();
    for submodule in known {
        if !submodules.contains(&submodule.path) && touched(git, submodule, cancel).await? {
            submodules.push(submodule.path.clone());
        }
    }
    if submodules.is_empty() {
        return Ok(LeftOut::default());
    }
    if let Some(path) = submodules.iter().find(|path| is_cut_off(&git.root, path)) {
        return Err(Error::CutOff(path.clone()));
    }
    let (inside, others): (Vec<_>, Vec<_>) = others
        .into_iter()
        .partition(|entry| submodules.iter().any(|path| entry.is_below(path)));
    let files = inside.into_iter().filter(|entry| !entry.is_deleted);
    let files: Vec<String> = files.map(|entry| entry.path).collect();
    let mut deleted = others.iter().filter(|entry| entry.is_deleted);
    if !files.is_empty() && deleted.any(|entry| entry.path != LIST) {
        return Err(Error::Stranded(some(&files)));
    }
    if others.iter().any(|entry| entry.path == LIST) {
        submodules.push(LIST.to_owned());
    }
    Ok(LeftOut { submodules, files })
}

/// The first of `files`, and how many more there are.
fn some(files: &[String]) -> String {
    let shown = files.len().min(NAMED);
    let names = files[..shown].join(", ");
    match files.len() - shown {
        0 => names,
        more => format!("{names}, +{more}"),
    }
}

/// Whether a file or a link stands in the place of a directory above `path`.
fn is_cut_off(root: &Path, path: &str) -> bool {
    let mut above = Path::new(path).ancestors().skip(1);
    above.any(|dir| {
        let meta = root.join(dir).symlink_metadata();
        meta.is_ok_and(|meta| !meta.is_dir())
    })
}

/// A path that is not in the index what it is in the base.
struct Entry {
    path: String,
    /// A submodule in one of the two.
    is_link: bool,
    is_deleted: bool,
}

impl Entry {
    fn is_below(&self, dir: &str) -> bool {
        let rest = self.path.strip_prefix(dir);
        rest.is_some_and(|rest| rest.starts_with('/'))
    }
}

async fn staged(git: &Git<'_>, base: &str) -> Result<Vec<Entry>> {
    let args = [
        "diff",
        "--cached",
        "--raw",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--ignore-submodules=none",
        base,
    ];
    let raw = git.run(&args).await?;
    let mut records = fields(&raw);
    let mut entries = Vec::new();
    while let (Some(about), Some(path)) = (records.next(), records.next()) {
        entries.push(Entry {
            path: utf8(path)?.to_owned(),
            is_link: is_link(about),
            is_deleted: about.ends_with(b" D"),
        });
    }
    Ok(entries)
}

/// By the start of a raw record, `:<old mode> <new mode> `.
fn is_link(about: &[u8]) -> bool {
    let modes = about.strip_prefix(b":").unwrap_or(about);
    modes.split(|&b| b == b' ').take(2).any(|m| m == b"160000")
}

/// Whether the directory of a submodule is neither empty, as in a new copy, nor a clean checkout
/// of its commit. The same for the submodules in it.
async fn touched(git: &Git<'_>, submodule: &Submodule, cancel: &CancellationToken) -> Result<bool> {
    let mut pending = in_dir(&git.root, vec![submodule.clone()]);
    while let Some((dir, submodule)) = pending.pop() {
        match dir.symlink_metadata() {
            Err(e) if submodule.skipped && e.kind() == ErrorKind::NotFound => continue,
            Ok(_) if !is_replaced(&dir) => {}
            _ => return Ok(true),
        }
        if !is_checkout(&dir) {
            continue;
        }
        match clean_checkout(&git.program, &dir, &submodule.commit, cancel).await {
            Ok(Some(inner)) => pending.extend(in_dir(&dir, inner)),
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            // One that Git cannot be asked about is not known to be unchanged.
            Ok(None) | Err(_) => return Ok(true),
        }
    }
    Ok(false)
}

/// The submodules of the repository at `dir` when it has `commit` checked out without changes, also
/// without files whose changes Git does not show.
async fn clean_checkout(
    program: &Program,
    dir: &Path,
    commit: &str,
    cancel: &CancellationToken,
) -> Result<Option<Vec<Submodule>>> {
    let git = open_copy(program, dir, cancel).await?;
    let head = git.line(&["rev-parse", "--verify", "HEAD"]).await?;
    let index = git.run(&INDEX).await?;
    let hides = fields(&index).any(|line| is_hidden(&git.root, line));
    if head != commit || hides || changes(&git).await? > 0 {
        return Ok(None);
    }
    links(&index).map(Some)
}

fn in_dir(dir: &Path, submodules: Vec<Submodule>) -> Vec<(PathBuf, Submodule)> {
    let place = |submodule: Submodule| (dir.join(&submodule.path), submodule);
    submodules.into_iter().map(place).collect()
}
