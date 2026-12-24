//! Reading the files of a `.workmate` directory: UTF-8 (a BOM is dropped), at most
//! [`MAX_FILE_BYTES`], and the list of a directory's entries in name order; where a file may
//! lead ([`SourceGuard`]). Only reads.

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use super::text;
use crate::permissions::{PathGuard, PathVerdict};

/// Where the files of the `.workmate` levels and the rule files may lead, by the path guard of
/// the permission policy ([`PathGuard`]): the real path (links followed) is never a secret or a
/// protected file, and at the project level it stays inside the project root. The user and
/// workspace levels are the user's own: links out of them are fine (dotfiles are often links),
/// secrets are not.
#[derive(Debug, Clone)]
pub struct SourceGuard {
    guard: PathGuard,
    /// The one file of the program that is read as rules ([`Self::with_own`]).
    own: Option<PathBuf>,
}

impl SourceGuard {
    /// `protected`: what the session's guard denies besides the secret file names.
    pub fn new(project_root: &Path, protected: &[PathBuf]) -> Self {
        Self {
            guard: PathGuard::new(project_root, protected),
            own: None,
        }
    }

    /// The same for the copy of the project at `copy` an agent works in ([`PathGuard::for_copy`]).
    pub fn for_copy(project_root: &Path, protected: &[PathBuf], copy: &Path) -> Self {
        Self {
            guard: PathGuard::new(project_root, protected).for_copy(copy, copy),
            own: None,
        }
    }

    /// `file` (the user's own rules, in the program's data directory) may be read although the
    /// directory is protected: on macOS and Windows it is the settings directory too. Only the
    /// file itself: a link at its place is checked like any other path.
    #[must_use]
    pub fn with_own(mut self, file: &Path) -> Self {
        let dir = file.parent().and_then(|dir| fs::canonicalize(dir).ok());
        self.own = dir.zip(file.file_name()).map(|(dir, name)| dir.join(name));
        self
    }

    /// `None`: `path` (absolute) may be read. Otherwise the warning to show; the file is
    /// skipped. `project`: a file of the project (its `.workmate`, `AGENTS.md`).
    pub fn refusal(&self, path: &Path, project: bool) -> Option<String> {
        self.problem(path, project)
            .map(|why| text::problem(path, why))
    }

    /// The reason of [`Self::refusal`] alone.
    pub(super) fn problem(&self, path: &Path, project: bool) -> Option<&'static str> {
        if self.own.is_some() && self.own == fs::canonicalize(path).ok() {
            return None;
        }
        match self.guard.check(path, self.guard.root(), false) {
            PathVerdict::Secret => Some(text::PROBLEM_SECRET),
            PathVerdict::Outside if project => Some(text::PROBLEM_OUTSIDE),
            PathVerdict::Inside | PathVerdict::Outside | PathVerdict::ProjectMeta => None,
        }
    }
}

/// A command, skill or tool file larger than this is skipped with a warning.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Why a file was not used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Problem {
    Io(String),
    TooBig,
    NotUtf8,
    Empty,
}

impl Problem {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Io(e) => format!("{}: {e}", text::PROBLEM_IO),
            Self::TooBig => format!("{} {MAX_FILE_BYTES} {}", text::PROBLEM_TOO_BIG, text::BYTES),
            Self::NotUtf8 => text::PROBLEM_NOT_UTF8.to_owned(),
            Self::Empty => text::PROBLEM_EMPTY.to_owned(),
        }
    }
}

/// The text of `path` without a BOM; an empty (or white-space only) file is [`Problem::Empty`].
pub(super) fn read_text(path: &Path) -> Result<String, Problem> {
    let file = fs::File::open(path).map_err(|e| Problem::Io(e.to_string()))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Problem::Io(e.to_string()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_FILE_BYTES {
        return Err(Problem::TooBig);
    }
    let text = String::from_utf8(bytes).map_err(|_| Problem::NotUtf8)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if text.trim().is_empty() {
        return Err(Problem::Empty);
    }
    Ok(text.to_owned())
}

/// The entries of `dir` sorted by name; a missing directory has none, an unreadable one gives a
/// warning.
pub(super) fn entries(dir: &Path, warnings: &mut Vec<String>) -> Vec<PathBuf> {
    let read = match fs::read_dir(dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            warnings.push(text::problem(dir, &Problem::Io(e.to_string()).describe()));
            return Vec::new();
        }
    };
    let mut paths: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    paths
}

/// The name of `path` as text, if it is valid Unicode.
pub(super) fn name_of(path: &Path) -> Option<&str> {
    path.file_name().and_then(std::ffi::OsStr::to_str)
}
