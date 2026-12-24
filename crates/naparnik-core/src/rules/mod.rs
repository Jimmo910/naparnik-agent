//! The rule files of a running session: read again before every user message, so that a change
//! counts without a restart; the rules of a subdirectory once a call touches a file in it; the
//! user's own file for the project (`/memory`, [`memory`]).
//!
//! What the model has is kept here for one engine ([`Rules::for_agent`]: every agent has its own).
//! The first message of a context carries all files in the preamble ([`crate::preamble`]); a later
//! one only the files that changed, marked as updated. All rules in force together stay within
//! [`INSTRUCTIONS_MAX_CHARS`], in the order of [`Rules::loaded`]: a file past it is cut.

mod below;
mod memory;
pub(crate) mod model_text;
pub(crate) mod text;

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::permissions::resolve_path;
use crate::preamble::{
    INSTRUCTIONS_MAX_CHARS, InstructionFile, InstructionFiles, InstructionKind, InstructionSources,
    collect_instruction_files, push_file,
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

/// What the model has.
#[derive(Debug, Default)]
struct Sent {
    /// The files of the preamble and the user's own file.
    base: Vec<InstructionFile>,
    /// The files of subdirectories, in the order they were added.
    below: Vec<InstructionFile>,
    /// `base` and `below` once the server takes the message being sent.
    next: Option<(Vec<InstructionFile>, Vec<InstructionFile>)>,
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

/// The real paths of `files`: a file reached twice is used once.
fn real_paths(files: &[InstructionFile]) -> HashSet<PathBuf> {
    let real = |file: &InstructionFile| fs::canonicalize(&file.path).ok();
    files.iter().filter_map(real).collect()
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
        let found = rules.base();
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
    fn base(&self) -> InstructionFiles {
        let place = &self.place;
        let mut found = collect_instruction_files(&InstructionSources {
            project_root: &place.project_root,
            cwd: &place.cwd,
            user_config_dir: &place.user_config_dir,
            workmate: place.workmate.as_ref(),
            protected: &place.protected,
        });
        if let Some(memory) = &place.memory {
            let guard = SourceGuard::new(&place.project_root, &place.protected).with_own(memory);
            let mut seen = real_paths(&found.files);
            let kind = InstructionKind::Memory;
            push_file(&mut found, &mut seen, &guard, memory.clone(), kind);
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
    fn again(&self, below: &[InstructionFile]) -> InstructionFiles {
        let guard = self.tree_guard();
        let (mut found, mut seen) = (InstructionFiles::default(), HashSet::new());
        for file in below {
            push_file(&mut found, &mut seen, &guard, file.path.clone(), file.kind);
        }
        found
    }

    /// Every rule file in force, as it is on the disk now, and what is not loaded and why.
    pub fn loaded(&self) -> InstructionFiles {
        let below = self.sent().below.clone();
        let mut found = self.base();
        let below = self.again(&below);
        found.files.extend(below.files);
        found.warnings.extend(below.warnings);
        found.skipped.extend(below.skipped);
        found
    }

    /// Reads the files for the next user message. `whole`: a preamble carries the files of the
    /// project, so only those of subdirectories can be an update.
    pub(crate) fn refresh(&self, whole: bool) -> Fresh {
        let base = self.base();
        let mut sent = self.sent();
        let below = self.again(&sent.below);
        let mut warnings = base.warnings;
        warnings.extend(below.warnings);
        let warnings = sent.news(warnings);

        let now: Vec<InstructionFile> = base.files.iter().chain(&below.files).cloned().collect();
        let from = if whole { base.files.len() } else { 0 };
        let old: Vec<&InstructionFile> = if whole {
            sent.below.iter().collect()
        } else {
            sent.base.iter().chain(&sent.below).collect()
        };
        let mut texts = Vec::new();
        let mut changed = Vec::new();
        for (file, share) in now.iter().zip(shares(&now)).skip(from) {
            let same =
                |known: &&InstructionFile| known.path == file.path && known.text == file.text;
            if !old.iter().any(same) {
                texts.push(model_text::changed(&file.path, Some(&file.text), share));
                changed.push(file.path.clone());
            }
        }
        for file in old {
            if !now.iter().any(|left| left.path == file.path) {
                texts.push(model_text::changed(&file.path, None, 0));
                changed.push(file.path.clone());
            }
        }
        sent.next = Some((base.files.clone(), below.files));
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

    /// The context is new or was compacted: the rules of subdirectories are added again when a
    /// call touches a file there.
    pub(crate) fn forget(&self) {
        self.sent().below.clear();
    }
}
