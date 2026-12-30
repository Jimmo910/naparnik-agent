//! The bounded directory probe behind [`super::detect`].

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::fs;
use std::io::{self, Read as _};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use super::xml::{XmlNode, scan};
use super::{CONFIGURATION_XML, EDT_CONFIGURATION_MDO, EDT_MANIFEST, EDT_PROJECT_FILE};

/// The project root is level 0; directories down to this level are listed.
pub const MAX_DEPTH: usize = 3;

/// Caps of one probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeLimits {
    /// Deepest directory level listed (root = 0).
    pub max_depth: usize,
    /// At most this many directories are listed.
    pub max_dirs: usize,
    /// At most this many directory entries are read, over all directories.
    pub max_entries: usize,
    /// At most this many entries of one directory are read, so that one wide directory (assets,
    /// generated files) cannot spend the whole `max_entries` budget.
    pub max_dir_entries: usize,
    /// At most this many files are read (their heads).
    pub max_files: usize,
    /// At most this many bytes of each file are read.
    pub head_bytes: usize,
}

impl Default for ProbeLimits {
    fn default() -> Self {
        Self {
            max_depth: MAX_DEPTH,
            max_dirs: 200,
            max_entries: 5_000,
            max_dir_entries: 1_000,
            max_files: 32,
            head_bytes: 64 * 1024,
        }
    }
}

/// One directory entry. A symbolic link is never a directory here (links are not followed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeEntry {
    pub name: String,
    pub is_dir: bool,
}

/// File system access of the probe; paths are relative to the project root (empty = the root).
pub trait ProbeFs {
    /// At most `max` entries of `dir`, in any order.
    fn read_dir(&mut self, dir: &Path, max: usize) -> io::Result<Vec<ProbeEntry>>;
    /// The first `max` bytes of `file`.
    fn read_head(&mut self, file: &Path, max: usize) -> io::Result<Vec<u8>>;
}

/// [`ProbeFs`] over the real file system below `root`; files are read only when they resolve to
/// a place below `root`.
#[derive(Debug, Clone)]
pub struct RealFs {
    root: PathBuf,
    /// A subsequent probe can complete a partial directory listing.
    pub(super) incomplete: BTreeSet<PathBuf>,
}

impl RealFs {
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            incomplete: BTreeSet::new(),
        }
    }

    /// Resume a bounded probe at the same depths and with one budget for all retries.
    pub(super) fn retry(&mut self, dirs: BTreeSet<PathBuf>, limits: &ProbeLimits) -> Listing {
        let mut queue: Vec<_> = dirs
            .iter()
            .map(|dir| (dir.clone(), dir.components().count()))
            .collect();
        queue.sort_by_key(|(_, depth)| *depth);
        self.incomplete = dirs;
        probe_from(self, limits, queue.into())
    }

    /// A saved branch is reached through ordinary directories, as in the initial probe.
    fn check_branch(&self, dir: &Path) -> io::Result<()> {
        let mut path = self.root.clone();
        for part in dir {
            path.push(part);
            if !path.symlink_metadata()?.is_dir() {
                return Err(io::ErrorKind::NotADirectory.into());
            }
        }
        Ok(())
    }
}

impl ProbeFs for RealFs {
    fn read_dir(&mut self, dir: &Path, max: usize) -> io::Result<Vec<ProbeEntry>> {
        let mut entries = Vec::new();
        if self.incomplete.contains(dir) {
            self.check_branch(dir)?;
            self.incomplete.remove(dir);
        }
        let mut failed = |_: &io::Error| {
            self.incomplete.insert(dir.to_owned());
        };
        let listing = fs::read_dir(self.root.join(dir)).inspect_err(&mut failed)?;
        for entry in listing.take(max) {
            let Ok(entry) = entry.inspect_err(&mut failed) else {
                continue;
            };
            let is_dir = entry
                .file_type()
                .inspect_err(&mut failed)
                .is_ok_and(|t| t.is_dir());
            entries.push(ProbeEntry {
                name: entry.file_name().to_string_lossy().into_owned(),
                is_dir,
            });
        }
        Ok(entries)
    }

    /// Refuses a file that resolves (through symbolic links) to a place outside the root.
    fn read_head(&mut self, file: &Path, max: usize) -> io::Result<Vec<u8>> {
        let path = fs::canonicalize(self.root.join(file))?;
        if !path.starts_with(fs::canonicalize(&self.root)?) {
            return Err(io::Error::other("outside the project"));
        }
        if !fs::metadata(&path)?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let mut head = Vec::new();
        fs::File::open(&path)?
            .take(u64::try_from(max).unwrap_or(u64::MAX))
            .read_to_end(&mut head)?;
        Ok(head)
    }
}

/// A listed directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedDir {
    /// Relative to the project root.
    pub path: PathBuf,
    /// Sorted by name.
    pub entries: Vec<ProbeEntry>,
}

/// The head of a file that may describe a 1C root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedFile {
    /// Relative to the project root.
    pub path: PathBuf,
    pub head: Vec<u8>,
}

/// What [`probe`] saw.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listing {
    /// Breadth first, names sorted within a directory.
    pub dirs: Vec<ListedDir>,
    /// Candidate files in the order they were read.
    pub files: Vec<ListedFile>,
    /// A limit was hit: some directories or files were not looked at.
    pub truncated: bool,
}

impl Listing {
    pub fn file(&self, path: &Path) -> Option<&ListedFile> {
        self.files.iter().find(|f| f.path == path)
    }
}

/// Directories never descended into: version control, build output, dependencies.
fn skipped(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target")
}

/// Lists the project breadth first down to `limits.max_depth`, reading the heads of candidate
/// files (`Configuration.xml`, `.project` with its `Configuration.mdo` and `PROJECT.PMF`,
/// `<Name>.xml` next to a `<Name>` directory). A directory that is a root itself is not
/// descended into (its subdirectories hold metadata objects, not other roots).
pub fn probe(fs: &mut dyn ProbeFs, limits: &ProbeLimits) -> Listing {
    probe_from(fs, limits, VecDeque::from([(PathBuf::new(), 0)]))
}

fn probe_from(
    fs: &mut dyn ProbeFs,
    limits: &ProbeLimits,
    mut queue: VecDeque<(PathBuf, usize)>,
) -> Listing {
    let mut listing = Listing::default();
    let mut visited = HashSet::new();
    let mut entries_left = limits.max_entries;
    let mut files_left = limits.max_files;
    while let Some((dir, depth)) = queue.pop_front() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        if listing.dirs.len() >= limits.max_dirs || entries_left == 0 {
            listing.truncated = true;
            break;
        }
        let max = entries_left.min(limits.max_dir_entries);
        let Ok(mut entries) = fs.read_dir(&dir, max) else {
            continue;
        };
        entries.truncate(max);
        entries_left -= entries.len();
        if entries_left == 0 || entries.len() == limits.max_dir_entries {
            listing.truncated = true;
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));

        let subdirs: HashSet<&str> = entries
            .iter()
            .filter(|e| e.is_dir)
            .map(|e| e.name.as_str())
            .collect();
        let mut is_root = false;
        let mut object_dirs = HashSet::new();
        let mut head = |path: &Path| read(fs, path, limits, &mut files_left, &mut listing);
        for entry in entries.iter().filter(|e| !e.is_dir) {
            let name = entry.name.as_str();
            if name == CONFIGURATION_XML {
                is_root |= prune_xml(head(&dir.join(name)).as_deref());
            } else if name == EDT_PROJECT_FILE {
                is_root |= probe_edt(&dir, &mut head);
            } else if let Some(stem) = xml_stem(name).filter(|s| subdirs.contains(s))
                && prune_xml(head(&dir.join(name)).as_deref())
            {
                object_dirs.insert(stem);
            }
        }
        if !is_root && depth < limits.max_depth {
            for entry in entries.iter().filter(|e| e.is_dir) {
                if skipped(&entry.name) || object_dirs.contains(entry.name.as_str()) {
                    continue;
                }
                queue.push_back((dir.join(&entry.name), depth + 1));
            }
        }
        listing.dirs.push(ListedDir { path: dir, entries });
    }
    listing
}

/// Descend into EDT projects of other natures (external processors).
fn probe_edt(dir: &Path, head: &mut impl FnMut(&Path) -> Option<Vec<u8>>) -> bool {
    let project = head(&dir.join(EDT_PROJECT_FILE));
    if project
        .as_deref()
        .and_then(super::edt_root_nature)
        .is_none()
    {
        return false;
    }
    for parts in [&EDT_CONFIGURATION_MDO[..], &EDT_MANIFEST[..]] {
        let extra = parts.iter().fold(dir.to_path_buf(), |p, part| p.join(part));
        head(&extra);
    }
    true
}

/// Only a different document element rules out metadata. Keep the name-based cutoff
/// when the head is missing or inconclusive so a large dump cannot exhaust the budget.
fn prune_xml(head: Option<&[u8]>) -> bool {
    let Some(head) = head else { return true };
    let mut prune = true;
    let _ = scan(&String::from_utf8_lossy(head), |node| {
        if let XmlNode::Start { path: [root], .. } = node {
            prune = root == "MetaDataObject";
        }
        ControlFlow::Break(())
    });
    prune
}

/// Reads the head of `path` into the listing if the file budget allows; returns a copy.
fn read(
    fs: &mut dyn ProbeFs,
    path: &Path,
    limits: &ProbeLimits,
    files_left: &mut usize,
    listing: &mut Listing,
) -> Option<Vec<u8>> {
    if *files_left == 0 {
        listing.truncated = true;
        return None;
    }
    *files_left -= 1;
    let head = fs.read_head(path, limits.head_bytes).ok()?;
    listing.files.push(ListedFile {
        path: path.to_path_buf(),
        head: head.clone(),
    });
    Some(head)
}

/// `Name` of `Name.xml` (any case of the extension), except `Configuration.xml`.
fn xml_stem(name: &str) -> Option<&str> {
    let (stem, ext) = name.rsplit_once('.')?;
    (ext.eq_ignore_ascii_case("xml") && !stem.is_empty()).then_some(stem)
}
