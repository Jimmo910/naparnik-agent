//! The rule files of a running session: read again before every user message, so that a change
//! counts without a restart; the rules of a subdirectory once a call touches a file in it; the
//! user's own file for the project (`/memory`, [`memory`]).
//!
//! What the model has is kept here for one engine ([`Rules::for_agent`]: every agent has its own).
//! The first message of a context carries all files in the preamble ([`crate::preamble`]); a later
//! one only the files that changed, marked as updated. Each refresh applies [`INSTRUCTIONS_MAX_CHARS`]
//! in the order of [`Rules::loaded`]. A smaller share does not shorten a still valid copy.

mod below;
mod memory;
pub(crate) mod model_text;
pub(crate) mod text;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::permissions::resolve_path;
use crate::preamble::{
    INSTRUCTIONS_MAX_CHARS, InstructionFile, InstructionFiles, InstructionKind, InstructionPaths,
    InstructionSources, collect_with_paths, push_file,
};
use crate::workmate::{Locations, SourceGuard};

pub use memory::RuleFiles;

/// Shown when `/add-dir` has no directory.
pub const ADD_DIR_USAGE: &str = text::ADD_DIR_USAGE;

/// Where the rules of a session are.
#[derive(Debug, Clone, Default)]
pub struct Place {
    pub project_root: PathBuf,
    pub cwd: PathBuf,
    /// As [`InstructionSources::user_config_dir`].
    pub user_config_dir: PathBuf,
    /// As [`InstructionSources::workmate`].
    pub workmate: Option<Locations>,
    /// The user's own file for the project ([`crate::config::Dirs::memory_file`]), the last of the rules.
    pub memory: Option<PathBuf>,
    /// Only a trusted project adds the rules of its subdirectories.
    pub trusted: bool,
    /// As [`InstructionSources::protected`]; the user's own file is read all the same.
    pub protected: Vec<PathBuf>,
}

/// Only the prefix that fit. Keep even a file with no room yet so it can be read again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Delivered {
    path: PathBuf,
    kind: InstructionKind,
    prefix: String,
    chars: usize,
    extent: Extent,
    unconfirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Extent {
    Whole,
    Cut,
    /// The file was named in an update but none of its text fit.
    NoRoom,
    /// Another path supplies the text and pays for it in the common budget.
    Linked {
        path: PathBuf,
        announced: bool,
    },
    Gone,
}

impl Delivered {
    fn active(&self) -> bool {
        !matches!(self.extent, Extent::Gone | Extent::Linked { .. })
    }

    /// The model still has a valid prefix at least as long as the one that would fit now.
    fn covers(&self, file: &InstructionFile, share: usize) -> bool {
        self.active()
            && self.chars >= share
            && self.kind == file.kind
            && file.text.starts_with(&self.prefix)
    }

    fn take(file: &InstructionFile, left: &mut usize) -> Self {
        let prefix: String = file.text.chars().take(*left).collect();
        let chars = prefix.chars().count();
        *left -= chars;
        Self {
            path: file.path.clone(),
            kind: file.kind,
            extent: if prefix.len() < file.text.len() {
                Extent::Cut
            } else {
                Extent::Whole
            },
            prefix,
            chars,
            unconfirmed: false,
        }
    }

    fn update(&mut self, file: &InstructionFile, previous: Option<&Self>) -> Option<String> {
        if let Some(known) = previous.filter(|known| known.covers(file, self.chars)) {
            self.unconfirmed = known.unconfirmed;
            if self.chars < known.chars || self.extent != known.extent {
                self.clone_from(known);
            }
            let cut = self.prefix.len() < file.text.len();
            if self.chars == 0 || cut == (self.extent == Extent::Cut) {
                return None;
            }
            self.extent = if cut { Extent::Cut } else { Extent::Whole };
            if self.unconfirmed {
                self.unconfirmed = false;
                return Some(model_text::changed(
                    &self.path,
                    Some(&file.text),
                    self.chars,
                ));
            }
            let remaining = file.text.chars().count() - self.chars;
            return Some(model_text::extent(&self.path, remaining));
        }
        if self.chars == 0 {
            previous?;
            self.extent = Extent::NoRoom;
        }
        Some(model_text::changed(
            &self.path,
            Some(&file.text),
            self.chars,
        ))
    }
}

/// An unchanged copy delivered by another name confirms the same text on retry.
fn linked(
    file: &Delivered,
    first: &mut Delivered,
    changed: &[PathBuf],
) -> (Extent, Option<String>) {
    let same = file.extent == first.extent && file.prefix == first.prefix;
    if same {
        first.unconfirmed &= file.unconfirmed;
    }
    // If both names supplied the same text, explain the link on the first update.
    let (announced, notify) = match &file.extent {
        Extent::Linked { path, announced } if *path == first.path => {
            (*announced, !announced && changed.contains(path))
        }
        _ => (false, !same),
    };
    let extent = Extent::Linked {
        path: first.path.clone(),
        announced: announced || notify,
    };
    let update = notify.then(|| model_text::linked(&file.path, &first.path));
    (extent, update)
}

/// Remember a withdrawal until the file returns. Keep the order in which calls found subdirectories.
fn withdrawals(
    old: &[Delivered],
    now: &mut Vec<Delivered>,
    paths: &InstructionPaths,
    texts: &mut Vec<String>,
    changed: &mut Vec<PathBuf>,
) {
    for (index, file) in old.iter().enumerate() {
        if now.iter().any(|left| left.path == file.path)
            || (file.chars == 0 && file.extent == Extent::Cut)
        {
            continue;
        }
        let first = paths.aliases.get(&file.path);
        let (extent, update) = match first.and_then(|p| now.iter_mut().find(|f| f.path == *p)) {
            Some(first) => linked(file, first, changed),
            None => {
                let gone = file.extent != Extent::Gone;
                (
                    Extent::Gone,
                    gone.then(|| model_text::changed(&file.path, None, 0)),
                )
            }
        };
        if let Some(update) = update {
            texts.push(update);
            changed.push(file.path.clone());
        }
        let entry = Delivered {
            path: file.path.clone(),
            kind: file.kind,
            prefix: String::new(),
            chars: 0,
            extent,
            unconfirmed: false,
        };
        now.insert(index.min(now.len()), entry);
    }
}

/// What the model has.
#[derive(Debug, Default)]
struct Sent {
    /// The files of the preamble and the user's own file.
    base: Vec<Delivered>,
    /// The files of subdirectories, in the order they were added.
    below: Vec<Delivered>,
    /// `base` and `below` once the server takes the message being sent.
    next: Option<(Vec<Delivered>, Vec<Delivered>)>,
    /// The model got a message ([`Rules::taken`]).
    given: bool,
    /// Rules it had were replaced later, or may have been since an earlier run of the session: an
    /// earlier place of the conversation has the old ones.
    replaced: bool,
    /// Refusals the user has seen.
    warned: Vec<String>,
    /// The files that calls name, by call id.
    touched: HashMap<String, Vec<PathBuf>>,
}

impl Sent {
    /// The warnings that were not given yet.
    fn news(&mut self, warnings: Vec<String>) -> Vec<String> {
        let fresh: Vec<String> = warnings
            .into_iter()
            .filter(|warning| !self.warned.contains(warning))
            .collect();
        self.warned.extend(fresh.iter().cloned());
        fresh
    }
}

/// The rule files for the next user message.
#[derive(Debug, Default)]
pub(crate) struct Fresh {
    /// All files of a preamble.
    pub(crate) files: Vec<InstructionFile>,
    /// The changed files for a message; `None`: nothing changed.
    pub(crate) update: Option<String>,
    /// The files `update` is about.
    pub(crate) changed: Vec<PathBuf>,
    pub(crate) warnings: Vec<String>,
}

/// The rules of one engine; shared with the front end for `/memory`, `/status` and `/context`.
#[derive(Debug)]
pub struct Rules {
    place: Place,
    /// The project whose subdirectories have rules: the root, or the copy an agent works in.
    tree: PathBuf,
    sent: Mutex<Sent>,
}

/// How many characters of each file fit into the common limit, in file order.
fn shares(files: &[InstructionFile]) -> Vec<usize> {
    let mut left = INSTRUCTIONS_MAX_CHARS;
    let share = |file: &InstructionFile| {
        let share = file.text.chars().count().min(left);
        left -= share;
        share
    };
    files.iter().map(share).collect()
}

impl Rules {
    /// The rules and what is there at the start; its warnings are the caller's to show.
    pub fn open(place: Place) -> (Self, InstructionFiles) {
        let tree = place.project_root.clone();
        let rules = Self {
            place,
            tree,
            sent: Mutex::default(),
        };
        let found = rules.base(&mut InstructionPaths::default());
        rules.sent().warned.clone_from(&found.warnings);
        (rules, found)
    }

    /// The same rules for an agent that works in `tree` (the project or a copy of it): its model
    /// has none of them yet.
    #[must_use]
    pub fn for_agent(&self, tree: &Path) -> Self {
        let warned = self.sent().warned.clone();
        Self {
            place: self.place.clone(),
            tree: tree.to_path_buf(),
            sent: Mutex::new(Sent {
                warned,
                ..Sent::default()
            }),
        }
    }

    fn sent(&self) -> MutexGuard<'_, Sent> {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The files of a preamble as they are on the disk, the user's own file last.
    fn base(&self, paths: &mut InstructionPaths) -> InstructionFiles {
        let place = &self.place;
        let sources = InstructionSources {
            project_root: &place.project_root,
            cwd: &place.cwd,
            user_config_dir: &place.user_config_dir,
            workmate: place.workmate.as_ref(),
            protected: &place.protected,
        };
        let mut found = collect_with_paths(&sources, paths);
        if let Some(memory) = &place.memory {
            let guard = SourceGuard::new(&place.project_root, &place.protected).with_own(memory);
            let kind = InstructionKind::Memory;
            push_file(&mut found, paths, &guard, memory.clone(), kind);
        }
        found
    }

    /// Where the rules of the subdirectories of [`Self::tree`] may lead.
    fn tree_guard(&self) -> SourceGuard {
        let (root, protected) = (&self.place.project_root, &self.place.protected);
        if resolve_path(&self.tree, &self.tree) == resolve_path(root, root) {
            SourceGuard::new(root, protected)
        } else {
            SourceGuard::for_copy(root, protected, &self.tree)
        }
    }

    /// The added files of subdirectories, read again.
    fn again(&self, below: &[Delivered], paths: &mut InstructionPaths) -> InstructionFiles {
        let guard = self.tree_guard();
        let mut found = InstructionFiles::default();
        for file in below {
            push_file(&mut found, paths, &guard, file.path.clone(), file.kind);
        }
        found
    }

    /// Every rule file in force, as it is on the disk now, and what is not loaded and why.
    pub fn loaded(&self) -> InstructionFiles {
        let below = self.sent().below.clone();
        let mut found = self.base(&mut InstructionPaths::default());
        let below = self.again(&below, &mut InstructionPaths::default());
        found.files.extend(below.files);
        found.warnings.extend(below.warnings);
        found.skipped.extend(below.skipped);
        found
    }

    /// Reads the files for the next user message. `whole`: a preamble carries the files of the
    /// project, so only those of subdirectories can be an update.
    pub(crate) fn refresh(&self, whole: bool) -> Fresh {
        let mut base_paths = InstructionPaths::default();
        let mut below_paths = InstructionPaths::default();
        let base = self.base(&mut base_paths);
        let mut sent = self.sent();
        let below = self.again(&sent.below, &mut below_paths);
        let mut warnings = base.warnings;
        warnings.extend(below.warnings);
        let warnings = sent.news(warnings);

        let files = base.files.iter().chain(&below.files);
        let mut left = INSTRUCTIONS_MAX_CHARS;
        let mut now: Vec<_> = files
            .clone()
            .map(|file| Delivered::take(file, &mut left))
            .collect();
        let from = if whole { base.files.len() } else { 0 };
        let old = sent.base.iter().filter(|_| !whole).chain(&sent.below);
        let mut texts = Vec::new();
        let mut changed = Vec::new();
        for (file, visible) in files.zip(&mut now).skip(from) {
            let previous = old.clone().find(|known| known.path == file.path);
            if let Some(update) = visible.update(file, previous) {
                texts.push(update);
                changed.push(file.path.clone());
            }
        }
        let mut below = now.split_off(base.files.len());
        if !whole {
            withdrawals(&sent.base, &mut now, &base_paths, &mut texts, &mut changed);
        }
        withdrawals(
            &sent.below,
            &mut below,
            &below_paths,
            &mut texts,
            &mut changed,
        );
        sent.next = Some((now, below));
        Fresh {
            files: base.files,
            update: (!texts.is_empty()).then(|| model_text::updated(&texts)),
            changed,
            warnings,
        }
    }

    /// The server took the message with the last [`Rules::refresh`].
    pub(crate) fn taken(&self) {
        let mut sent = self.sent();
        sent.touched.clear();
        if let Some((base, below)) = sent.next.take() {
            sent.replaced |= sent.given && sent.base != base;
            sent.given = true;
            sent.base = base;
            sent.below = below;
        }
    }

    /// The session goes on from an earlier run: which rules its messages had is not known here.
    pub(crate) fn resumed(&self) {
        self.sent().replaced = true;
    }

    /// After a rewind the model may have other rules than those known here: it needs a preamble.
    pub(crate) fn replaced(&self) -> bool {
        self.sent().replaced
    }

    /// Keep watching these paths for edits and withdrawals. The next call in the
    /// directory supplies the rules again unless an update has already done so.
    pub(crate) fn unconfirmed(&self) {
        for file in &mut self.sent().below {
            file.unconfirmed = true;
        }
    }

    /// The context is new or was compacted: the rules of subdirectories are added again when a
    /// call touches a file there.
    pub(crate) fn forget(&self) {
        self.sent().below.clear();
    }
}
