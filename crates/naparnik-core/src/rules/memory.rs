//! `/memory`: the list of the rule files and the user's own file for the project.

use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use super::{INSTRUCTIONS_MAX_CHARS, Rules, shares, text};
use crate::preamble::InstructionKind;
use crate::session::create_private_dir;
use crate::workmate::rule_row;

/// The answer to `/memory`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleFiles {
    pub report: String,
    /// The files to choose from, each with its line; the user's own one also before it exists.
    pub files: Vec<(String, PathBuf)>,
}

/// A rule without the list mark of its line.
fn rule(line: &str) -> &str {
    let line = line.trim();
    line.strip_prefix("- ").unwrap_or(line).trim()
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(line.as_bytes())
}

impl Rules {
    pub fn files(&self) -> RuleFiles {
        let found = self.loaded();
        let mut missing: Vec<String> = found.warnings;
        missing.extend(found.skipped);
        let mut rows = Vec::new();
        let mut files = Vec::new();
        for (file, share) in found.files.iter().zip(shares(&found.files)) {
            let row = rule_row(file);
            if share < file.text.chars().count() {
                missing.push(text::cut(&file.path, INSTRUCTIONS_MAX_CHARS));
            }
            files.push((row.clone(), file.path.clone()));
            rows.push(row);
        }
        let memory = self.place.memory.as_deref();
        let has_own = found
            .files
            .iter()
            .any(|file| file.kind == InstructionKind::Memory);
        if let Some(memory) = memory.filter(|_| !has_own) {
            files.push((text::new_memory(memory), memory.to_path_buf()));
        }
        RuleFiles {
            report: text::report(&rows, &missing, self.place.trusted, memory),
            files,
        }
    }

    /// `/memory <text>`: adds one line to the user's own file. The answer is for the screen.
    pub fn remember(&self, words: &str) -> Result<String, String> {
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        let line = rule(&words);
        let Some(path) = &self.place.memory else {
            return Err(text::NO_MEMORY.to_owned());
        };
        let failed = |e: io::Error| text::not_written(path, &e.to_string());
        let old = match fs::read(path) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(failed(e)),
        };
        if old.lines().any(|known| rule(known) == line) {
            return Ok(text::known(line, path));
        }
        let start = if old.is_empty() || old.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        append(path, &format!("{start}- {line}\n")).map_err(failed)?;
        let mut answer = text::remembered(line, path);
        let found = self.loaded().files;
        let mut sizes = found.iter().zip(shares(&found));
        let cut = sizes.any(|(file, share)| {
            file.kind == InstructionKind::Memory && share < file.text.chars().count()
        });
        if cut {
            answer.push('\n');
            answer.push_str(&text::cut(path, INSTRUCTIONS_MAX_CHARS));
        }
        Ok(answer)
    }
}
