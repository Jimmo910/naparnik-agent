//! The rules of subdirectories: `AGENTS.md` and `.workmate/WORKMATE.md` between the project root
//! and a file that a call read or edited go into the result of that call, once.

use std::path::{Path, PathBuf};

use super::{Delivered, Extent, Rules, Sent, model_text, real_paths};
use crate::permissions::{components_under, resolve_path};
use crate::preamble::{
    AGENTS_FILE, INSTRUCTIONS_MAX_CHARS, InstructionFile, InstructionFiles, InstructionKind,
    dirs_from_root, push_file, render_instructions,
};
use crate::workmate::{self, Level};

/// What a call adds.
#[derive(Debug, Default)]
pub(crate) struct Below {
    /// For the result of the call; `None`: nothing new.
    pub(crate) text: Option<String>,
    pub(crate) repeated_read: Option<String>,
    pub(crate) references_output: bool,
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
    pub(crate) fn for_call(&self, call_id: &str, read: Option<&str>) -> Below {
        let mut sent = self.sent();
        let Some(paths) = sent.touched.remove(call_id) else {
            return Below::default();
        };
        let guard = self.tree_guard();
        let known = sent
            .base
            .iter()
            .chain(&sent.below)
            .filter(|file| !file.unconfirmed && file.extent != Extent::Gone);
        let mut seen = real_paths(known.clone().map(|file| &file.path));
        let used: usize = known.map(|file| file.chars).sum();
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
        let repeated_read = repeated_read(&sent.below, &paths, read);
        if found.files.is_empty() {
            return Below {
                repeated_read,
                warnings,
                ..Below::default()
            };
        }
        let budget = INSTRUCTIONS_MAX_CHARS.saturating_sub(used);
        let mut left = budget;
        let delivered: Vec<_> = found
            .files
            .iter()
            .map(|file| Delivered::take(file, &mut left))
            .collect();
        let reference = reference_read(&mut found.files, &delivered, budget, &paths, read);
        let budget = reference.unwrap_or(budget);
        let mut instructions = render_instructions(&found.files, budget);
        let read_path = match (paths.as_slice(), read) {
            ([path], Some(_)) => Some(path.as_path()),
            _ => None,
        };
        for file in delivered {
            sent.include_below(file, &mut instructions, read_path);
        }
        let text = model_text::below(&instructions);
        let files = found.files.iter().map(|file| file.path.clone()).collect();
        Below {
            text: Some(text),
            repeated_read,
            references_output: reference.is_some(),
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

impl Sent {
    /// Restored files keep their original position in the next refresh.
    fn include_below(
        &mut self,
        mut file: Delivered,
        instructions: &mut String,
        read: Option<&Path>,
    ) {
        // A retry through another link takes the place of the unconfirmed delivery.
        let previous = self.below.iter_mut().find(|old| {
            old.path == file.path || (old.unconfirmed && same_file(&old.path, &file.path))
        });
        let Some(previous) = previous else {
            self.below.push(file);
            return;
        };
        if file.chars == 0 {
            file.extent = Extent::NoRoom;
            instructions.push_str("\n\n");
            let just_read = read.is_some_and(|path| same_file(&file.path, path));
            instructions.push_str(&model_text::no_room(&file.path, just_read));
        }
        *previous = file;
    }
}

fn repeated_read(known: &[Delivered], paths: &[PathBuf], read: Option<&str>) -> Option<String> {
    let ([path], Some(output)) = (paths, read) else {
        return None;
    };
    let file = known.iter().find(|file| {
        !file.unconfirmed
            && file.extent == Extent::Whole
            && same_file(&file.path, path)
            && complete_read(output, &file.prefix)
    })?;
    Some(model_text::already_read(&file.path))
}

/// A complete numbered read can stand in for the same file under its instruction header.
/// Charge the original text against the budget even when the reference is shorter.
fn reference_read(
    files: &mut [InstructionFile],
    delivered: &[Delivered],
    budget: usize,
    paths: &[PathBuf],
    read: Option<&str>,
) -> Option<usize> {
    let ([path], Some(output)) = (paths, read) else {
        return None;
    };
    for (file, visible) in files.iter_mut().zip(delivered) {
        if visible.extent == Extent::Whole
            && same_file(&file.path, path)
            && complete_read(output, &file.text)
        {
            file.text = model_text::read_reference(output.lines().count());
            return Some(budget - visible.chars + file.text.chars().count());
        }
    }
    None
}

fn same_file(file: &Path, read: &Path) -> bool {
    file == read || matches!((file.canonicalize(), read.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Match every line and its number. Offsets, continuation notices and cut lines fail the match.
fn complete_read(output: &str, text: &str) -> bool {
    let mut shown = String::new();
    for (index, entry) in output.lines().enumerate() {
        let Some((number, body)) = entry.split_once('\t') else {
            return false;
        };
        if number.parse::<usize>() != Ok(index + 1) {
            return false;
        }
        shown.push_str(body);
        shown.push('\n');
    }
    // The instruction reader trims trailing whitespace, and read_file normalizes CRLF.
    shown.trim_end().lines().eq(text.lines())
}
