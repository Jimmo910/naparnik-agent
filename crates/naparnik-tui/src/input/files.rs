//! The project's file list for `@` completion.

use std::path::Path;

use ignore::WalkBuilder;
use naparnik_core::names::protected_key;
use naparnik_core::permissions::{PathGuard, is_secret_name};

use super::complete::lower;

/// Most files listed: a huge tree is cut off rather than walked whole, and the popup says so.
/// A dump of a big configuration has 10-20 thousand files.
pub const MAX_FILES: usize = 100_000;

/// Files of a project for `@` completion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileIndex {
    /// Paths relative to the root, `/`-separated on every OS, in walk order (sorted by name
    /// within each directory). Added with [`Self::push`].
    pub paths: Vec<String>,
    /// The same paths lower-cased: made with the list, off the UI thread.
    pub(super) lowered: Vec<String>,
    /// The walk stopped at [`MAX_FILES`].
    pub truncated: bool,
}

impl FileIndex {
    pub(super) fn new(paths: Vec<String>, truncated: bool) -> Self {
        let lowered = paths.iter().map(|path| lower(path)).collect();
        Self {
            paths,
            lowered,
            truncated,
        }
    }

    /// Adds a path at the end.
    pub fn push(&mut self, path: String) {
        self.lowered.push(lower(&path));
        self.paths.push(path);
    }
}

/// Lists the files under `root` for `@` completion: `.gitignore` and `.ignore` are respected
/// (also outside a git repository), hidden files are included, `.git` and `.naparnik` are
/// skipped, and so are secret files (`.env`, keys; [`is_secret_name`]) and what `guard` (the
/// session's, for this root) protects, with everything inside: nothing there is listed or
/// entered. Symlinks are not followed. Blocking: run it off the UI thread for a big tree.
pub fn scan_files(root: &Path, guard: &PathGuard) -> FileIndex {
    scan(root, guard, MAX_FILES)
}

fn scan(root: &Path, guard: &PathGuard, cap: usize) -> FileIndex {
    let protected = guard.walk_check();
    let base = root.to_path_buf();
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .require_git(false)
        .follow_links(false)
        .filter_entry(move |e| {
            let name = e.file_name().to_string_lossy();
            e.depth() == 0
                || !(matches!(protected_key(&name).as_ref(), ".git" | ".naparnik")
                    || e.path().strip_prefix(&base).is_ok_and(&protected))
        })
        .sort_by_file_name(|a, b| a.cmp(b));
    let mut index = FileIndex::default();
    for entry in builder.build().flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file())
            || is_secret_name(&entry.file_name().to_string_lossy())
        {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        if index.paths.len() == cap {
            index.truncated = true;
            break;
        }
        let parts: Vec<_> = relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect();
        index.push(parts.join("/"));
    }
    index
}

#[cfg(test)]
mod tests {
    use std::fs;

    use crossterm::event::KeyCode;
    use naparnik_core::sandbox::policy::protected_with_home_secrets;

    use super::*;
    use crate::input::InputState;
    use crate::input::tests::{key, typed};

    /// The list for `dir` with no protected places.
    fn plain(dir: &Path) -> FileIndex {
        scan_files(dir, &PathGuard::new(dir, &[]))
    }

    fn tree(files: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for file in files {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
        }
        dir
    }

    #[test]
    fn respects_gitignore_and_skips_secrets_and_service_dirs() {
        let dir = tree(&[
            "src/main.rs",
            "src/lib.rs",
            "target/out.bin",
            "debug.log",
            ".env",
            ".env.local",
            "keys/id_rsa",
            "cert.pem",
            "notes.md",
            ".git/config",
            ".naparnik/session.json",
            "nested/.naparni\u{212a}/session.json",
            "nested/.g\u{200d}it/config",
            "keys/id_r\u{17f}a",
            "README.md",
        ]);
        fs::write(dir.path().join(".gitignore"), "target/\n*.log\n").unwrap();
        let index = plain(dir.path());
        assert_eq!(
            index.paths,
            [
                ".gitignore",
                "README.md",
                "notes.md",
                "src/lib.rs",
                "src/main.rs"
            ]
        );
        assert!(!index.truncated);
    }

    #[test]
    fn gitignore_counts_outside_a_git_repository() {
        let dir = tree(&["keep.rs", "build/out.bin", "trace.log"]);
        fs::write(dir.path().join(".gitignore"), "build/\n*.log\n").unwrap();
        assert!(!dir.path().join(".git").exists());
        assert_eq!(plain(dir.path()).paths, [".gitignore", "keep.rs"]);
    }

    #[test]
    fn stops_at_the_cap() {
        let dir = tree(&["a", "b", "c", "d"]);
        let guard = PathGuard::new(dir.path(), &[]);
        let index = scan(dir.path(), &guard, 3);
        assert_eq!(index.paths, ["a", "b", "c"]);
        assert!(index.truncated);
        assert!(!scan(dir.path(), &guard, 4).truncated);
    }

    /// The size of a big configuration dump: the file that comes last by name is offered.
    #[test]
    fn the_last_of_twenty_thousand_files_is_completed() {
        let dir = tempfile::tempdir().unwrap();
        for d in 0..200 {
            let part = dir.path().join(format!("Documents/d{d:03}"));
            fs::create_dir_all(&part).unwrap();
            let files = if d == 199 { 99 } else { 100 };
            for f in 0..files {
                fs::File::create(part.join(format!("f{f:02}.bsl"))).unwrap();
            }
        }
        fs::File::create(dir.path().join("Documents/d199/Последний.bsl")).unwrap();
        let index = plain(dir.path());
        assert_eq!(index.paths.len(), 20_000);
        assert_eq!(index.paths.last().unwrap(), "Documents/d199/Последний.bsl");
        assert!(!index.truncated);
        let mut state = InputState::new();
        state.set_file_index(index);
        typed(&mut state, "@последний");
        assert!(state.is_popup_open());
        state.handle_key(key(KeyCode::Tab));
        assert_eq!(state.text(), "@Documents/d199/Последний.bsl ");
    }

    /// A project that is a home directory (invented): nothing from a protected directory and no
    /// protected file is offered, in the list of the file tools.
    #[test]
    fn protected_places_are_not_offered() {
        let dir = tree(&[
            ".ssh/config",
            ".aws/credentials",
            ".config/gh/hosts.yml",
            ".config/other/tool.toml",
            ".docker/config.json",
            ".docker/daemon.json",
            ".netrc",
            "notes.txt",
            "proj/.ssh/readme.md",
        ]);
        let protected = protected_with_home_secrets(&[], Some(dir.path()));
        let guard = PathGuard::new(dir.path(), &protected);
        assert_eq!(
            scan_files(dir.path(), &guard).paths,
            [
                ".config/other/tool.toml",
                ".docker/daemon.json",
                "notes.txt",
                "proj/.ssh/readme.md",
            ]
        );
        // The project inside a protected place: its files are all refused, so none is offered.
        let inside = dir.path().join(".ssh");
        let guard = PathGuard::new(&inside, &protected);
        assert!(scan_files(&inside, &guard).paths.is_empty());
    }

    /// A big invented tree with the whole list: everything ordinary is found, nothing protected.
    #[test]
    fn a_big_tree_with_protected_places_is_listed() {
        let mut files = Vec::new();
        for d in 0..200 {
            files.extend((0..20).map(|f| format!("src/module{d:03}/part/file{f:02}.rs")));
        }
        let secrets = [".ssh/a", ".aws/b", ".config/gcloud/c", ".mozilla/firefox/d"];
        files.extend(secrets.map(str::to_owned));
        let refs: Vec<&str> = files.iter().map(String::as_str).collect();
        let dir = tree(&refs);
        let protected = protected_with_home_secrets(&[], Some(dir.path()));
        let guard = PathGuard::new(dir.path(), &protected);
        let index = scan(dir.path(), &guard, usize::MAX);
        assert_eq!(index.paths.len(), 4000);
        assert!(index.paths.iter().all(|p| p.starts_with("src/")));
    }
}
