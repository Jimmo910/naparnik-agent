//! A continuation is a position in the sorted walk. It holds no paths or results.
//! Recheck the prefix, then search from the first unprinted entry with fresh file contents.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use naparnik_core::tool::ReadRecord;

use super::{GrepArgs, Mode};

/// The first file to read and the number of entries before that file.
#[derive(Default)]
pub(super) struct Start {
    pub file: usize,
    pub before: usize,
}

impl Start {
    pub fn parse(args: &GrepArgs) -> Option<Self> {
        let Some(cursor) = &args.cursor else {
            return Some(Self::default());
        };
        let mut parts = cursor.split('.');
        let file = parts.next()?.parse().ok()?;
        let before = parts.next()?.parse().ok()?;
        (before <= args.view.offset).then_some(Self { file, before })
    }
}

/// A page can lose entries to make room for its footer. Keep a position for each file
/// contributing entries and one lookahead, at most 501 positions regardless of project size.
struct Position {
    file: usize,
    before: usize,
    prefix: u64,
    content: Option<[u8; 32]>,
}

impl Position {
    fn token(&self, offset: usize) -> String {
        let mut hash = DefaultHasher::new();
        (self.prefix, self.file, self.before, offset, self.content).hash(&mut hash);
        format!("{}.{}.{:016x}", self.file, self.before, hash.finish())
    }
}

pub(super) struct Walk {
    prefix: DefaultHasher,
    positions: Vec<Position>,
    multiple_files: bool,
}

impl Walk {
    pub fn new(args: &GrepArgs) -> Self {
        let mut prefix = DefaultHasher::new();
        (&args.pattern, &args.path, &args.glob, args.ignore_case).hash(&mut prefix);
        (args.view.mode, args.view.context).hash(&mut prefix);
        Self {
            prefix,
            positions: Vec::new(),
            multiple_files: args.cursor.is_some(),
        }
    }

    /// Changes of membership, order or file metadata invalidate the position. Metadata
    /// alone cannot prove that earlier results still hold, so never reuse them or their totals.
    pub fn visit(&mut self, index: usize, path: &Path, past_page: bool) {
        self.multiple_files |= index > 0;
        if past_page {
            return;
        }
        path.as_os_str().hash(&mut self.prefix);
        let Ok(meta) = path.symlink_metadata() else {
            return;
        };
        (meta.len(), meta.modified().ok()).hash(&mut self.prefix);
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()).hash(&mut self.prefix);
        }
    }

    pub fn record(&mut self, file: usize, before: usize, mode: Mode, text: &str) {
        // Only content can split a file. In both other modes the new page searches
        // the whole file, without relying on the old hit or count.
        let content = (mode == Mode::Content).then(|| ReadRecord::digest(text.as_bytes()));
        self.positions.push(Position {
            file,
            before,
            prefix: self.prefix.finish(),
            content,
        });
    }

    pub fn token(&self, offset: usize) -> Option<String> {
        self.positions
            .iter()
            .rev()
            .find(|pos| pos.before <= offset)
            .map(|pos| pos.token(offset))
    }

    pub fn offer(&self, offset: usize, max_chars: usize) -> Option<String> {
        // Leave room for an entry, the continuation notice and the next position.
        if !self.multiple_files || max_chars < 200 {
            return None;
        }
        self.token(offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::search::grep_args;

    #[test]
    fn a_split_file_changes_the_token_even_with_identical_metadata() {
        let args = grep_args(&serde_json::json!({"pattern":"hit"})).unwrap();
        let token = |text: &str| {
            // Keep the walk identical, including ctime on Unix.
            let mut walk = Walk::new(&args);
            walk.record(0, 0, Mode::Content, text);
            walk.token(1).unwrap()
        };
        assert_ne!(token("hit\nhit a\n"), token("hit\nhit b\n"));
    }
}
