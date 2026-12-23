//! The rules of subdirectories: `AGENTS.md` and `.workmate/WORKMATE.md` between the project root
//! and a file that a call read or edited go into the result of that call, once.

use std::path::{Path, PathBuf};

use super::{Rules, model_text, real_paths};
use crate::permissions::{components_under, resolve_path};
use crate::preamble::{
    AGENTS_FILE, INSTRUCTIONS_MAX_CHARS, InstructionFiles, InstructionKind, dirs_from_root,
    push_file, render_instructions,
};
use crate::workmate::{self, Level};

/// What a call adds.
#[derive(Debug, Default)]
pub(crate) struct Below {
    /// For the result of the call; `None`: nothing new.
    pub(crate) text: Option<String>,
    pub(crate) files: Vec<PathBuf>,
    pub(crate) warnings: Vec<String>,
}

impl Rules {
    /// The call `call_id` names `paths` (absolute).
    pub(crate) fn touch(&self, call_id: &str, paths: Vec<PathBuf>) {
        if self.place.trusted {
            self.sent().touched.insert(call_id.to_owned(), paths);
        }
    }

    /// The rules for the files of the call, which has succeeded, that the model does not have yet.
    pub(crate) fn for_call(&self, call_id: &str) -> Below {
        let mut sent = self.sent();
        let Some(paths) = sent.touched.remove(call_id) else {
            return Below::default();
        };
        let guard = self.tree_guard();
        let mut seen = real_paths(&sent.base);
        seen.extend(real_paths(&sent.below));
        let mut found = InstructionFiles::default();
        for dir in paths.iter().flat_map(|path| self.dirs_of(path)) {
            let agents = dir.join(AGENTS_FILE);
            push_file(
                &mut found,
                &mut seen,
                &guard,
                agents,
                InstructionKind::Agents,
            );
            if self.place.workmate.is_some() {
                let rules = dir.join(workmate::DIR).join(workmate::RULES_FILE);
                let kind = InstructionKind::Workmate(Level::Project);
                push_file(&mut found, &mut seen, &guard, rules, kind);
            }
        }
        let warnings = sent.news(found.warnings);
        if found.files.is_empty() {
            return Below {
                warnings,
                ..Below::default()
            };
        }
        let known = sent.base.iter().chain(&sent.below);
        let used: usize = known.map(|file| file.text.chars().count()).sum();
        let left = INSTRUCTIONS_MAX_CHARS.saturating_sub(used);
        let text = model_text::below(&render_instructions(&found.files, left));
        let files = found.files.iter().map(|file| file.path.clone()).collect();
        sent.below.extend(found.files);
        Below {
            text: Some(text),
            files,
            warnings,
        }
    }

    /// The directories strictly below the root of the project on the way to the file `path`, but
    /// for those the preamble has the rules of. None: not a file of the project.
    fn dirs_of(&self, path: &Path) -> Vec<PathBuf> {
        let file = resolve_path(path, &self.tree);
        let root = resolve_path(&self.tree, &self.tree);
        let Some(mut parts) = components_under(&file, &root).filter(|_| file.is_file()) else {
            return Vec::new();
        };
        parts.pop();
        let place = &self.place;
        let above = dirs_from_root(&place.project_root, &place.cwd);
        let in_preamble =
            |parts: &[String]| above.contains(&place.project_root.join(parts.join("/")));
        (1..=parts.len())
            .map(|depth| &parts[..depth])
            .filter(|parts| !in_preamble(parts))
            .map(|parts| self.tree.join(parts.iter().collect::<PathBuf>()))
            .collect()
    }
}
