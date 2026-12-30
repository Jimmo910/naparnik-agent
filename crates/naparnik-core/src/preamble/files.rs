//! Collect one copy of each instruction file and remember the paths sharing it.

use std::collections::HashMap;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use super::{InstructionFile, InstructionFiles, InstructionKind};
use crate::workmate::{Level, SourceGuard};

/// Bytes read from one instruction file at most (a guard against huge files).
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Only a file accepted by the source guard can be an alias of a loaded file.
#[derive(Default)]
pub(crate) struct InstructionPaths {
    seen: HashMap<PathBuf, PathBuf>,
    pub(crate) aliases: HashMap<PathBuf, PathBuf>,
}

impl InstructionPaths {
    pub(crate) fn remember(&mut self, path: &Path) {
        if let Ok(real) = path.canonicalize() {
            self.seen.insert(real, path.to_owned());
        }
    }
}

pub(crate) fn push_file(
    found: &mut InstructionFiles,
    paths: &mut InstructionPaths,
    guard: &SourceGuard,
    path: PathBuf,
    kind: InstructionKind,
) {
    if !fs::metadata(&path).is_ok_and(|m| m.is_file()) {
        return;
    }
    let project = matches!(
        kind,
        InstructionKind::Agents | InstructionKind::Workmate(Level::Project)
    );
    if let Some(refused) = guard.refusal(&path, project) {
        found.warnings.push(refused);
        return;
    }
    let key = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if let Some(first) = paths.seen.get(&key) {
        paths.aliases.insert(path, first.clone());
        return;
    }
    let Some(text) = read_text(&path).filter(|text| !text.is_empty()) else {
        found.skipped.push(crate::rules::text::no_text(&path));
        return;
    };
    paths.seen.insert(key, path.clone());
    found.files.push(InstructionFile { path, text, kind });
}

fn read_text(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_FILE_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    Some(text.trim_end().to_owned())
}
