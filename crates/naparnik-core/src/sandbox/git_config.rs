//! What in a git directory can make git run a program (the repository watch of bwrap,
//! [`super::bwrap::repo_watch`]): keys of `config` and `config.worktree` outside [`SAFE_KEYS`],
//! a `commondir` (it moves config and hooks elsewhere), hooks (entries of `hooks/` not ending in
//! `.sample`), and the same in the git directories of submodules and linked worktrees
//! (`modules/`, `worktrees/`).
//!
//! The list of keys is an allow-list on purpose: the keys that name programs are many and grow
//! with every git version (`core.fsmonitor`, `core.hooksPath`, `core.sshCommand`, filters, diff
//! and merge drivers, aliases, pagers, editors, `include.path`, ...); what `git init`,
//! `git remote add` and `git config user.*` write is short. A line the parser does not understand
//! counts as unsafe too, so a config git would read differently than this parser can only cause a
//! false alarm, never hide a key.

use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// `(section, key)` pairs, lower case, whatever the subsection: what a repository's config may hold
/// without git running anything it names.
pub const SAFE_KEYS: &[(&str, &str)] = &[
    ("core", "repositoryformatversion"),
    ("core", "filemode"),
    ("core", "bare"),
    ("core", "logallrefupdates"),
    ("core", "ignorecase"),
    ("core", "precomposeunicode"),
    ("core", "symlinks"),
    ("core", "autocrlf"),
    ("core", "eol"),
    ("core", "safecrlf"),
    ("core", "quotepath"),
    ("core", "sharedrepository"),
    ("core", "checkstat"),
    ("core", "trustctime"),
    ("core", "untrackedcache"),
    // A path (the working tree of a submodule's git directory, `git clone --recursive`): no
    // program is named there; hooks and config stay in the git directory.
    ("core", "worktree"),
    // Booleans of sparse checkout (`git clone --sparse`, `git sparse-checkout`).
    ("core", "sparsecheckout"),
    ("core", "sparsecheckoutcone"),
    ("index", "sparse"),
    ("extensions", "objectformat"),
    ("extensions", "refstorage"),
    ("extensions", "worktreeconfig"),
    // A remote's name (older git, partial clone).
    ("extensions", "partialclone"),
    ("remote", "url"),
    ("remote", "pushurl"),
    ("remote", "fetch"),
    ("remote", "tagopt"),
    ("remote", "prune"),
    // Partial clone (`git clone --filter`): a boolean and a filter spec; a missing object is
    // fetched from the remote's `url`, already allowed above.
    ("remote", "promisor"),
    ("remote", "partialclonefilter"),
    ("remote", "mirror"),
    ("branch", "remote"),
    ("branch", "merge"),
    ("branch", "rebase"),
    ("branch", "pushremote"),
    ("branch", "description"),
    ("user", "name"),
    ("user", "email"),
    ("init", "defaultbranch"),
    ("receive", "denycurrentbranch"),
    ("pull", "rebase"),
    ("pull", "ff"),
    ("push", "default"),
    ("push", "autosetupremote"),
    ("submodule", "url"),
    ("submodule", "active"),
    ("gc", "auto"),
    // A number git-lfs writes (`git lfs install` in a clone); the filters it runs are in the
    // user's own config, not this one.
    ("lfs", "repositoryformatversion"),
];

/// The config files of a git directory.
const CONFIG_FILES: &[&str] = &["config", "config.worktree"];

/// The file of a git directory that names its common directory.
pub(super) const COMMON_DIR: &str = "commondir";

/// The largest config, `.git` or `commondir` file read; a larger config is a finding itself, and
/// the sandbox refuses a command for the other two ([`super::SandboxError::GitPathFile`]).
const MAX_CONFIG_BYTES: u64 = 256 * 1024;

/// How deep `modules/` and `worktrees/` are searched, and how many directories at most.
const MAX_SUB_DEPTH: usize = 4;
const MAX_SUB_DIRS: usize = 256;

/// The longest line of a finding shown.
const MAX_SHOWN_CHARS: usize = 160;

/// The findings of one git directory: a key that identifies each (changes when the finding
/// changes: the config line, the hook file's identity) and the text shown for it.
pub type Findings = BTreeMap<String, String>;

/// The findings of the git directory `git_dir` (see the module documentation).
pub fn findings(git_dir: &Path) -> Findings {
    let mut out = Findings::new();
    one_dir(git_dir, &mut out);
    for sub in ["modules", "worktrees"] {
        let mut stack = vec![(git_dir.join(sub), 0usize)];
        let mut seen = 0usize;
        while let Some((dir, depth)) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                seen += 1;
                if seen > MAX_SUB_DIRS || depth >= MAX_SUB_DEPTH {
                    let shown = format!("{}: …", git_dir.join(sub).display());
                    out.insert(shown.clone(), shown);
                    return out;
                }
                let path = entry.path();
                one_dir(&path, &mut out);
                stack.push((path, depth + 1));
            }
        }
    }
    out
}

/// The findings of `dir` itself: its config files, `commondir`, hooks.
fn one_dir(dir: &Path, out: &mut Findings) {
    for name in CONFIG_FILES {
        let path = dir.join(name);
        match read_small(&path) {
            Ok(None) => {}
            Ok(Some(text)) => {
                for line in unsafe_lines(&text) {
                    let shown = format!("{}: {line}", path.display());
                    out.insert(shown.clone(), shown);
                }
            }
            Err(why) => {
                let shown = format!("{}: {why}", path.display());
                out.insert(shown.clone(), shown);
            }
        }
    }
    let commondir = dir.join("commondir");
    if commondir.symlink_metadata().is_ok() {
        let shown = commondir.display().to_string();
        out.insert(shown.clone(), shown);
    }
    let Ok(hooks) = fs::read_dir(dir.join("hooks")) else {
        let hooks = dir.join("hooks");
        if hooks.symlink_metadata().is_ok() && !hooks.is_dir() {
            let shown = hooks.display().to_string();
            out.insert(shown.clone(), shown);
        }
        return;
    };
    if dir
        .join("hooks")
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        let shown = dir.join("hooks").display().to_string();
        out.insert(shown.clone(), shown);
    }
    for entry in hooks.flatten() {
        if entry.file_name().to_string_lossy().ends_with(".sample") {
            continue;
        }
        let path = entry.path();
        let shown = path.display().to_string();
        out.insert(format!("{shown}\0{}", identity(&path)), shown);
    }
}

/// What changes when a file is replaced or changed: device, inode, change time (Unix).
#[cfg(unix)]
fn identity(path: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    path.symlink_metadata()
        .map(|m| format!("{}:{}:{}.{}", m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
        .unwrap_or_default()
}

/// What changes when a file is replaced or changed: its length and modification time.
#[cfg(not(unix))]
fn identity(path: &Path) -> String {
    path.symlink_metadata()
        .map(|m| format!("{}:{:?}", m.len(), m.modified().ok()))
        .unwrap_or_default()
}

/// The text of `path` when it is a regular file of at most `MAX_CONFIG_BYTES` (not a symlink:
/// git would follow it, so it is a finding); `Ok(None)`: it does not exist.
pub fn read_small(path: &Path) -> Result<Option<String>, &'static str> {
    match read_small_bytes(path)? {
        None => Ok(None),
        Some(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| "not UTF-8"),
    }
}

/// [`read_small`] as bytes.
pub(super) fn read_small_bytes(path: &Path) -> Result<Option<Vec<u8>>, &'static str> {
    let Ok(meta) = path.symlink_metadata() else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Err("not a regular file");
    }
    read_regular(path, MAX_CONFIG_BYTES).map(Some)
}

/// The bytes of `path`, which was a regular file a moment ago. A command that still runs can put a
/// FIFO there: opening it must not wait for a writer, and it is refused by what was opened.
fn read_regular(path: &Path, limit: u64) -> Result<Vec<u8>, &'static str> {
    let file = open_without_waiting(path).map_err(|_| "unreadable")?;
    let meta = file.metadata().map_err(|_| "unreadable")?;
    if !meta.is_file() {
        return Err("not a regular file");
    }
    if meta.len() > limit {
        return Err("too large to check");
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "unreadable")?;
    if bytes.len() as u64 > limit {
        return Err("too large to check");
    }
    Ok(bytes)
}

#[cfg(unix)]
fn open_without_waiting(path: &Path) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
}

/// `O_NONBLOCK` of `asm-generic/fcntl.h` (x86-64 and arm64). This crate has no dependency that
/// offers it.
#[cfg(target_os = "linux")]
const O_NONBLOCK: i32 = 0o4000;

/// `O_NONBLOCK` of `sys/fcntl.h` in macOS and the BSDs.
#[cfg(all(unix, not(target_os = "linux")))]
const O_NONBLOCK: i32 = 0x4;

/// No FIFO can stand under a path there.
#[cfg(not(unix))]
fn open_without_waiting(path: &Path) -> std::io::Result<fs::File> {
    fs::File::open(path)
}

/// The lines of the config `text` whose key is not in [`SAFE_KEYS`], and the lines this parser
/// does not understand (trimmed, shortened). Continuation lines are not joined: a line that
/// continues a value is checked as a key line of its own (at worst a false alarm).
pub fn unsafe_lines(text: &str) -> Vec<String> {
    let mut section = String::new();
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim();
        if line.starts_with('[') {
            let Some(end) = line.find(']') else {
                out.push(shorten(line));
                continue;
            };
            section = section_name(&line[1..end]);
            line = line[end + 1..].trim();
        }
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let key = line.split('=').next().unwrap_or_default().trim();
        let valid = key.starts_with(|c: char| c.is_ascii_alphabetic())
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        let key = key.to_ascii_lowercase();
        if !valid || !SAFE_KEYS.contains(&(section.as_str(), key.as_str())) {
            out.push(shorten(line));
        }
    }
    out
}

/// The section name of a header's inside (`core`, `remote "origin"`, `branch.main`): lower case,
/// up to a space, a dot or a quote.
fn section_name(inside: &str) -> String {
    inside
        .trim()
        .split(|c: char| c.is_whitespace() || c == '.' || c == '"')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn shorten(line: &str) -> String {
    if line.chars().count() <= MAX_SHOWN_CHARS {
        return line.to_owned();
    }
    let mut short: String = line.chars().take(MAX_SHOWN_CHARS).collect();
    short.push('…');
    short
}

/// The findings of a repository location (see [`super::bwrap::repo_watch`]): those of the git
/// directory it stands for ([`git_dir_of`]); a `.git` file or symlink that names no existing
/// directory is one finding itself (git refuses to work under such a `.git` file today, but the
/// directory it names may be made later, and a parser that reads it differently than git must
/// not hide a repository).
pub fn location_findings(location: &Path) -> Findings {
    if let Some(git_dir) = git_dir_of(location) {
        return findings(&git_dir);
    }
    let mut out = Findings::new();
    if location.symlink_metadata().is_ok() {
        let shown = format!("{}: names no git directory", location.display());
        out.insert(shown.clone(), shown);
    }
    out
}

/// The git directory a repository location stands for (see [`super::bwrap::repo_watch`]): a
/// directory holding `HEAD` is one itself; a `.git` directory is one; a `.git` symlink stands
/// for its target, a `.git` file for the directory its `gitdir: ` line names (relative to the
/// file's directory), read as git reads it ([`gitfile_target`]). `None`: no existing directory.
pub fn git_dir_of(location: &Path) -> Option<PathBuf> {
    let is_git = location.file_name().is_some_and(|name| {
        name.to_string_lossy()
            .eq_ignore_ascii_case(super::git::GIT_DIR)
    });
    if !is_git {
        return Some(location.to_path_buf());
    }
    let meta = location.symlink_metadata().ok()?;
    if meta.is_dir() {
        return Some(location.to_path_buf());
    }
    if meta.file_type().is_symlink() {
        return fs::canonicalize(location).ok().filter(|t| t.is_dir());
    }
    gitfile_dir(location).ok().flatten()
}

/// The existing directory a `.git` file names. `Ok(None)`: there is no file, or it names none. An
/// error: the file cannot be read as [`read_small_bytes`] reads.
pub(super) fn gitfile_dir(path: &Path) -> Result<Option<PathBuf>, &'static str> {
    let content = read_small_bytes(path)?;
    let named = content.and_then(|content| gitfile_target(&content));
    Ok(named.and_then(|named| existing_dir(&path.parent()?.join(named))))
}

/// The existing common directory the file `commondir` of the git directory `git` names, relative
/// to `git` unless absolute. `Ok(None)`: there is no file, or it names no other directory. An
/// error: the file cannot be read as [`read_small_bytes`] reads, or its path is not one here.
pub(super) fn common_dir(git: &Path) -> Result<Option<PathBuf>, &'static str> {
    let Some(content) = read_small_bytes(&git.join(COMMON_DIR))? else {
        return Ok(None);
    };
    let named = path_bytes(&content);
    if named.is_empty() {
        return Ok(None);
    }
    let named = path_from_bytes(named.to_vec()).ok_or("not UTF-8")?;
    Ok(existing_dir(&git.join(named)))
}

/// `path`, canonical, when it is a directory.
fn existing_dir(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().filter(|dir| dir.is_dir())
}

/// The path a `.git` file's `content` names, as git reads it: the content starts with exactly
/// `gitdir: `, the rest is read by [`path_bytes`]. `None`: not that form, or an empty path.
fn gitfile_target(content: &[u8]) -> Option<PathBuf> {
    let named = path_bytes(content.strip_prefix(b"gitdir: ")?);
    if named.is_empty() {
        return None;
    }
    path_from_bytes(named.to_vec())
}

/// The path in `content` as git reads it from a `.git` file (after `gitdir: `) and from
/// `commondir`: all trailing line ends (`\n`, `\r`) are dropped, then the path ends at a NUL byte;
/// spaces and any other bytes are part of it.
fn path_bytes(content: &[u8]) -> &[u8] {
    let mut named = content;
    while let [head @ .., b'\n' | b'\r'] = named {
        named = head;
    }
    let end = named.iter().position(|&b| b == 0).unwrap_or(named.len());
    &named[..end]
}

/// `bytes` as a path: any bytes on Unix, UTF-8 elsewhere.
#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> Option<PathBuf> {
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `git init` (2.39 to 2.47) writes is safe; programs, includes, unknown keys, headers
    /// with keys on the same line and lines the parser does not understand are not.
    #[test]
    fn only_allow_listed_keys_are_safe() {
        let init = "[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n\
                    \tlogallrefupdates = true\n[remote \"origin\"]\n\turl = https://x/y.git\n\
                    \tfetch = +refs/heads/*:refs/remotes/origin/*\n[branch \"main\"]\n\
                    \tremote = origin\n\tmerge = refs/heads/main\n# comment\n; other\n\
                    [user]\n\tname = A B\n\temail = a@b\n[extensions]\n\tobjectformat = sha256\n";
        assert!(unsafe_lines(init).is_empty(), "{:?}", unsafe_lines(init));
        // What `git clone --recursive` (a submodule's config), `--filter`, `--mirror`, `--sparse`
        // and `git lfs install` write.
        let clones = "[core]\n\tworktree = ../../../sub\n\tsparseCheckout = true\n\
                      \tsparseCheckoutCone = true\n[index]\n\tsparse = true\n\
                      [remote \"origin\"]\n\tpromisor = true\n\tpartialclonefilter = blob:none\n\
                      \tmirror = true\n[extensions]\n\tpartialClone = origin\n\
                      [lfs]\n\trepositoryformatversion = 0\n";
        assert!(
            unsafe_lines(clones).is_empty(),
            "{:?}",
            unsafe_lines(clones)
        );
        let evil = "[core]\n\tbare = false\n\tFSMonitor = \"touch x\"\n\
                    [core] hooksPath = h\n[include]\n\tpath = ../x\n[alias]\n\tst = !sh\n\
                    [filter \"a\"]\n\tclean = c\n[remote \"o\"]\n\tuploadpack = u\n\
                    [core \"x\"] sshCommand = s\n\tbad line here\n[unclosed\n\turl = a \\\n\
                    [branch.main]\n\tremote = o\n";
        assert_eq!(
            unsafe_lines(evil),
            [
                "FSMonitor = \"touch x\"",
                "hooksPath = h",
                "path = ../x",
                "st = !sh",
                "clean = c",
                "uploadpack = u",
                "sshCommand = s",
                "bad line here",
                "[unclosed",
                "url = a \\",
            ]
        );
    }

    /// A fresh repository (config of `git init`, sample hooks) has no findings; a hook, a
    /// `commondir`, an unsafe key in `config.worktree` or in a submodule's git directory, a
    /// symlinked config each are one; a changed hook changes its key.
    #[test]
    fn findings_of_a_git_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let git = tmp.path().join(".git");
        fs::create_dir_all(git.join("hooks")).unwrap();
        fs::write(git.join("config"), "[core]\n\tbare = false\n").unwrap();
        fs::write(git.join("hooks/pre-commit.sample"), "#!/bin/sh\n").unwrap();
        fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(findings(&git).is_empty());
        fs::write(git.join("hooks/pre-commit"), "#!/bin/sh\n").unwrap();
        fs::write(git.join("commondir"), "../x\n").unwrap();
        fs::write(git.join("config.worktree"), "[core]\n\tpager = p\n").unwrap();
        fs::create_dir_all(git.join("modules/sub")).unwrap();
        fs::write(git.join("modules/sub/config"), "[core]\n\tfsmonitor = f\n").unwrap();
        let found = findings(&git);
        assert_eq!(found.len(), 4, "{found:?}");
        let expected = [
            format!("{}: pager = p", git.join("config.worktree").display()),
            format!(
                "{}: fsmonitor = f",
                git.join("modules").join("sub").join("config").display()
            ),
            git.join("commondir").display().to_string(),
            git.join("hooks").join("pre-commit").display().to_string(),
        ];
        for line in expected {
            assert!(
                found.values().any(|actual| actual == &line),
                "{line}: {found:?}"
            );
        }
        fs::write(git.join("hooks/new"), "#!/bin/sh\necho changed\n").unwrap();
        fs::rename(git.join("hooks/new"), git.join("hooks/pre-commit")).unwrap();
        let again = findings(&git);
        assert_ne!(
            found.keys().collect::<Vec<_>>(),
            again.keys().collect::<Vec<_>>()
        );
        #[cfg(unix)]
        {
            let other = tmp.path().join("other");
            fs::create_dir_all(&other).unwrap();
            fs::write(other.join("real-config"), "[core]\n").unwrap();
            std::os::unix::fs::symlink(other.join("real-config"), other.join("config")).unwrap();
            let found = findings(&other);
            assert!(
                found
                    .values()
                    .any(|s| s.ends_with("config: not a regular file")),
                "{found:?}"
            );
        }
    }

    /// A FIFO that took the place of a config after the check of the path is refused at once,
    /// without a writer.
    #[cfg(unix)]
    #[test]
    fn a_fifo_in_the_place_of_a_file_does_not_block() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("config");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        assert!(made.unwrap().success());
        assert_eq!(
            read_regular(&fifo, MAX_CONFIG_BYTES),
            Err("not a regular file")
        );
    }

    /// A `.git` file's path as git reads it: exact `gitdir: `, only trailing line ends dropped,
    /// spaces kept, cut at a NUL; other forms and an empty path name nothing.
    #[test]
    fn gitfile_target_reads_like_git() {
        let t = |c: &[u8]| gitfile_target(c);
        assert_eq!(t(b"gitdir: ../x \n"), Some(PathBuf::from("../x ")));
        assert_eq!(t(b"gitdir:  x\r\n\n"), Some(PathBuf::from(" x")));
        assert_eq!(t(b"gitdir: a\0b\n"), Some(PathBuf::from("a")));
        assert_eq!(t(b"gitdir:x\n"), None);
        assert_eq!(t(b" gitdir: x\n"), None);
        assert_eq!(t(b"GITDIR: x\n"), None);
        assert_eq!(t(b"gitdir: \n"), None);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let named = t(b"gitdir: \xff\n").unwrap();
            assert_eq!(named.as_os_str().as_bytes(), b"\xff");
        }
    }

    /// A `.git` file or symlink that names no directory is a finding itself.
    #[test]
    fn a_gitfile_naming_nothing_is_a_finding() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(".git"), "gitdir: missing\n").unwrap();
        let found = location_findings(&tmp.path().join(".git"));
        assert!(
            found
                .values()
                .any(|s| s.ends_with(".git: names no git directory")),
            "{found:?}"
        );
        assert!(location_findings(&tmp.path().join("gone/.git")).is_empty());
    }

    /// The git directory of a location: a HEAD directory itself, a `.git` directory, the target
    /// of a `.git` file (relative `gitdir:`) or symlink; nothing for a dangling one.
    #[test]
    fn git_dir_of_a_location() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(base.join("a/.git")).unwrap();
        fs::create_dir_all(base.join("store/b.git")).unwrap();
        fs::create_dir_all(base.join("b")).unwrap();
        fs::write(base.join("b/.git"), "gitdir: ../store/b.git\n").unwrap();
        fs::create_dir_all(base.join("c")).unwrap();
        fs::write(base.join("c/.git"), "gitdir: ../missing\n").unwrap();
        assert_eq!(git_dir_of(&base.join("a/.git")), Some(base.join("a/.git")));
        assert_eq!(
            git_dir_of(&base.join("b/.git")),
            Some(base.join("store/b.git"))
        );
        assert_eq!(git_dir_of(&base.join("c/.git")), None);
        assert_eq!(git_dir_of(&base.join("store")), Some(base.join("store")));
        #[cfg(unix)]
        {
            fs::create_dir_all(base.join("d")).unwrap();
            std::os::unix::fs::symlink(base.join("store/b.git"), base.join("d/.git")).unwrap();
            assert_eq!(
                git_dir_of(&base.join("d/.git")),
                Some(base.join("store/b.git"))
            );
        }
    }
}
