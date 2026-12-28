//! Check ignored destinations after the patch is complete. A similar file can be
//! build output or a move with edits. Keep the patch and the working directory.
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use super::git::{Git, names};
use super::{Error, Result, Worktree, fields, litter, staging, utf8};

const MAX_FILES: usize = 256;
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PLACES: usize = 50;

#[derive(Debug, Clone, Default)]
pub struct Ignored {
    /// These paths contain an exact copy of a file deleted by the patch.
    pub copies: Vec<String>,
    /// Possible moves out of the patch, from the deleted path to the ignored one.
    pub moves: Vec<(String, String)>,
    /// Top directories and single files. A dot stands for the whole copy.
    pub unchecked: Vec<String>,
    /// Kept for inspection on an incomplete check or a deletion alongside ignored files.
    pub kept: Option<PathBuf>,
}

impl Ignored {
    fn missed(&mut self, path: &str) {
        let place = path.find('/').map_or(path, |end| &path[..=end]);
        if self.unchecked.iter().any(|p| p == place || p == ".") {
            return;
        }
        if self.unchecked.len() < MAX_PLACES - 1 {
            self.unchecked.push(place.to_owned());
        } else {
            self.unchecked.push(".".into());
        }
    }
}

pub(super) async fn check(mut git: Git<'_>, wt: &Worktree, scope: &[String]) -> Result<Ignored> {
    let mut report = Ignored::default();
    match inspect(&mut git, wt, scope, &mut report).await {
        Ok(()) => {}
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(_) => report.missed("."),
    }
    if !report.moves.is_empty() || !report.unchecked.is_empty() {
        report.kept = Some(wt.root.clone());
    }
    Ok(report)
}

async fn inspect(
    git: &mut Git<'_>,
    wt: &Worktree,
    scope: &[String],
    report: &mut Ignored,
) -> Result<()> {
    let args = [
        "ls-files",
        "--others",
        "--ignored",
        "--exclude-standard",
        "-z",
    ];
    let listing = git.walk_output(&args).await?;
    let skipped = staging::unreadable(&listing.stderr);
    for dir in skipped.shown {
        report.missed(&format!("{dir}/"));
    }
    if skipped.more > 0 || !listing.status.success() {
        report.missed(".");
    }
    if listing.stdout.is_empty() {
        return Ok(());
    }

    let base = &wt.base;
    let deleted = deletions(git, base, scope).await?;
    // Similarity can identify a move, but cannot rule out a rewrite. A rename
    // wholly inside the patch does not by itself require keeping the checkout.
    let warn = !deleted.unpaired.is_empty();
    if warn {
        report.kept = Some(wt.root.clone());
    }
    let sizes = deleted.sizes(git).await?;
    let (root, raw) = (git.root.clone(), listing.stdout);
    let candidates = tokio::task::spawn_blocking(move || candidates(&root, &raw, &sizes, warn))
        .await
        .map_err(std::io::Error::other)?;
    for place in candidates.report.unchecked {
        report.missed(&place);
    }
    let paths = candidates.paths;
    if paths.is_empty() {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let index = dir.path().join("index");
    let original = git.index.replace(index.clone()).ok_or(Error::Ownership)?;
    tokio::task::spawn_blocking(move || std::fs::copy(original, index))
        .await
        .map_err(std::io::Error::other)??;
    match compare(git, base, scope, &deleted, &paths, report).await {
        Err(Error::Cancelled) => Err(Error::Cancelled),
        Err(_) => {
            for path in paths {
                report.missed(&path);
            }
            Ok(())
        }
        Ok(()) => Ok(()),
    }
}

#[derive(Default)]
struct Candidates {
    paths: Vec<String>,
    report: Ignored,
}

fn candidates(root: &Path, raw: &[u8], sizes: &BTreeSet<u64>, warn: bool) -> Candidates {
    let mut found = Candidates::default();
    let mut remaining = MAX_BYTES;
    let mut by_product = litter::ignored_by_product(root);
    for name in fields(raw) {
        let Ok(path) = utf8(name) else {
            found.report.missed(&String::from_utf8_lossy(name));
            continue;
        };
        if by_product(path) {
            if warn {
                found.report.missed(path);
            }
            continue;
        }
        let Some(size) = file_size(root, path) else {
            found.report.missed(path);
            continue;
        };
        // At Git's default similarity threshold the smaller file needs at least half the bytes.
        let possible = size.div_ceil(2)..=size.saturating_mul(2);
        if sizes.range(possible).next().is_none() {
            if warn {
                found.report.missed(path);
            }
            continue;
        }
        if found.paths.len() >= MAX_FILES || size > remaining {
            found.report.missed(path);
        } else {
            remaining -= size;
            found.paths.push(path.to_owned());
        }
    }
    found
}

/// Never pass a directory (including a nested repository) to add -f.
fn file_size(root: &Path, path: &str) -> Option<u64> {
    if path.ends_with('/') {
        return None;
    }
    let meta = root.join(path).symlink_metadata().ok()?;
    (meta.is_file() || meta.is_symlink()).then_some(meta.len())
}

#[derive(Default)]
struct Deleted {
    blobs: HashSet<String>,
    /// Deletions for which Git found no destination inside the patch.
    unpaired: HashSet<String>,
}

impl Deleted {
    async fn sizes(&self, git: &Git<'_>) -> Result<BTreeSet<u64>> {
        let mut input = String::new();
        for blob in &self.blobs {
            input.push_str(blob);
            input.push('\n');
        }
        let args = ["cat-file", "--batch-check=%(objectsize)"];
        let output = git.fed(&args, input.as_bytes()).await?;
        utf8(&output)?
            .lines()
            .map(|line| line.parse().map_err(|_| invalid()))
            .collect()
    }
}

fn invalid() -> Error {
    Error::Git("invalid move check output".into())
}

async fn diff(git: &Git<'_>, base: &str, scope: &[String], options: &[&str]) -> Result<Vec<u8>> {
    let mut args = vec![
        "diff",
        "--cached",
        "--no-abbrev",
        "-z",
        "--no-ext-diff",
        "--no-textconv",
    ];
    args.extend_from_slice(options);
    args.push(base);
    args.extend(scope.iter().map(String::as_str));
    git.run(&args).await
}

/// Raw records are a header and a source, with a second path for renames.
async fn deletions(git: &Git<'_>, base: &str, scope: &[String]) -> Result<Deleted> {
    let output = diff(git, base, scope, &["--raw", "-M", "--diff-filter=DR"]).await?;
    let mut deleted = Deleted::default();
    let mut records = fields(&output);
    while let Some(header) = records.next() {
        let blob = utf8(header)?.split(' ').nth(2).ok_or_else(invalid)?;
        deleted.blobs.insert(blob.to_owned());
        let path = utf8(records.next().ok_or_else(invalid)?)?;
        if header.ends_with(b" D") {
            deleted.unpaired.insert(path.to_owned());
        } else {
            records.next().ok_or_else(invalid)?;
        }
    }
    Ok(deleted)
}

/// Git before 2.34 doesn't know --sparse. Exit 1 can leave good entries alongside failures.
async fn add(git: &Git<'_>, paths: &[String]) -> Result<()> {
    let args = [
        "--literal-pathspecs",
        "add",
        "-f",
        "--ignore-errors",
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
        "--sparse",
    ];
    let input = names(paths.iter().map(String::as_str));
    match git.search(&args, &input).await {
        Err(Error::Git(why)) if why.contains("sparse") => {
            git.search(&args[..args.len() - 1], &input).await?;
        }
        other => {
            other?;
        }
    }
    Ok(())
}

/// Remove exact copies before asking Git to pair renames. An exact match would otherwise
/// hide an edited move from the same source.
async fn compare(
    git: &Git<'_>,
    base: &str,
    scope: &[String],
    deleted: &Deleted,
    paths: &[String],
    report: &mut Ignored,
) -> Result<()> {
    add(git, paths).await?;
    let options = ["--raw", "--no-renames", "--diff-filter=A"];
    let output = diff(git, base, scope, &options).await?;
    let mut pending: HashSet<_> = paths.iter().map(String::as_str).collect();
    let mut records = fields(&output);
    while let Some(header) = records.next() {
        let path = utf8(records.next().ok_or_else(invalid)?)?;
        let blob = utf8(header)?.split(' ').nth(3).ok_or_else(invalid)?;
        if pending.remove(path) && deleted.blobs.contains(blob) {
            report.copies.push(path.to_owned());
        }
    }
    for path in paths {
        if pending.contains(path.as_str()) {
            report.missed(path);
        }
    }
    if !report.copies.is_empty() {
        let remove = ["update-index", "--force-remove", "-z", "--stdin"];
        let input = names(report.copies.iter().map(String::as_str));
        git.fed(&remove, &input).await?;
    }
    let options = ["--name-status", "-M", "--diff-filter=R"];
    let output = diff(git, base, scope, &options).await?;
    let mut records = fields(&output);
    while records.next().is_some() {
        let from = utf8(records.next().ok_or_else(invalid)?)?;
        let to = utf8(records.next().ok_or_else(invalid)?)?;
        if deleted.unpaired.contains(from) && paths.iter().any(|p| p == to) {
            report.moves.push((from.to_owned(), to.to_owned()));
        }
    }
    if !deleted.unpaired.is_empty() {
        for path in paths {
            if !report.copies.contains(path) && !report.moves.iter().any(|(_, to)| to == path) {
                report.missed(path);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
