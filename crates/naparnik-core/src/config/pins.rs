//! The files of a project that a command names, pinned by their content.
//!
//! Trust pins the project's settings file, so nobody can change a command there unnoticed; but
//! `node tools/guard.mjs` stays the same command when `tools/guard.mjs` changes. [`pin_files`]
//! takes the hashes of such files when the user trusts the project, [`changed_file`] compares
//! them right before the command is started. For the commands of the project file given as an
//! argument list: hooks and stdio MCP servers.
//!
//! Named are: an argument that is a path, the value of `--key=path`, and the program if it is
//! given with a directory (otherwise it comes from `PATH`). What those files load themselves is
//! not known here.
//!
//! A file has its name from the path without `..`, but it is read where the program will open it:
//! the OS goes through the directories as they really are, so with a link in place of `tools`,
//! `tools/../x` is another file. One that is elsewhere than its name says is never the pinned one.
//! A link without such a detour (`.venv/bin/python`) is compared by the content it leads to.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use super::trust::{canonical, sha256_hex};

/// Path from the project root with `/` -> SHA-256 (lower-case hex) of the file.
pub type FilePins = BTreeMap<String, String>;

/// What Windows appends to a program name without an extension.
const PROGRAM_EXTENSIONS: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// The pins of the existing files of the project at `root` that `commands` name. Each comes with
/// the directory it starts in, relative to `root` (empty: `root` itself).
pub fn pin_files<'a>(
    commands: impl IntoIterator<Item = (Vec<String>, &'a Path)>,
    root: &Path,
) -> FilePins {
    commands
        .into_iter()
        .flat_map(|(command, dir)| named_files(&command, dir, root, root))
        .filter_map(|file| Some((file.hash()?, file.name)))
        .filter(|(hash, _)| hash != NOT_PINNABLE)
        .map(|(hash, name)| (name, hash))
        .collect()
}

/// The first file named by `command` that is not the pinned one: changed, removed or new. The
/// command starts in `dir` of `cwd`: `root`, or a copy of the project (an agent's), whose files
/// are compared then.
pub fn changed_file(
    command: &[String],
    dir: &Path,
    cwd: &Path,
    root: &Path,
    pins: &FilePins,
) -> Option<String> {
    let pin = |name: &str| pins.get(name).filter(|pin| *pin != NOT_PINNABLE);
    named_files(command, dir, cwd, root)
        .into_iter()
        .find(|file| file.hash().as_ref() != pin(&file.name))
        .map(|file| file.name)
}

/// In place of the hash of a file that cannot be read or is not where its name says: equal to no
/// pin.
const NOT_PINNABLE: &str = "";

/// A path that a command names.
struct Named {
    name: String,
    /// As the program opens it.
    opened: PathBuf,
    /// Without `..`: what the name says.
    written: PathBuf,
}

impl Named {
    /// `None`: no such file.
    fn hash(&self) -> Option<String> {
        let real = |path: &Path| std::fs::canonicalize(path).ok().filter(|p| p.is_file());
        let file = match (real(&self.opened), real(&self.written)) {
            (None, None) => return None,
            (Some(opened), Some(written)) if opened == written => opened,
            // `gone/../x`: the OS opens nothing, a program that takes `..` out itself opens `x`.
            (None, Some(written)) if !self.opened.exists() => written,
            _ => return Some(NOT_PINNABLE.to_owned()),
        };
        let hash = std::fs::read(file).map(|bytes| sha256_hex(&bytes));
        Some(hash.unwrap_or_else(|_| NOT_PINNABLE.to_owned()))
    }
}

/// The paths inside `cwd` or `root` that `command`, started in `dir` of `cwd`, may name, whether
/// there is a file or not.
fn named_files(command: &[String], dir: &Path, cwd: &Path, root: &Path) -> Vec<Named> {
    let mut named = Vec::new();
    for (position, argument) in command.iter().enumerate() {
        let is_program = position == 0;
        if is_program && !argument.contains(['/', '\\']) {
            continue;
        }
        let mut paths = vec![argument.clone()];
        if is_program && cfg!(windows) {
            paths.extend(PROGRAM_EXTENSIONS.map(|extension| format!("{argument}{extension}")));
        }
        if let Some((_, value)) = argument.split_once('=') {
            paths.push(value.to_owned());
        }
        for path in paths {
            let opened = cwd.join(dir).join(path);
            let written = normalize(&opened);
            if let Some(name) = name_in_project(&written, &opened, cwd, root) {
                named.push(Named {
                    name,
                    opened,
                    written,
                });
            }
        }
    }
    named
}

/// The name of a file in `cwd` or `root`: as written, then with links followed (a project opened
/// through a link, a path that leads into the project only as the OS opens it).
fn name_in_project(written: &Path, opened: &Path, cwd: &Path, root: &Path) -> Option<String> {
    let dirs = [cwd, root];
    let name = dirs
        .iter()
        .find_map(|dir| name_in(written, &normalize(dir)));
    name.or_else(|| {
        let real = [opened, written].map(|path| std::fs::canonicalize(path).ok());
        real.iter()
            .flatten()
            .find_map(|file| dirs.iter().find_map(|dir| name_in(file, &canonical(dir))))
    })
}

/// `file` relative to `dir` with `/`; `None` outside of it.
fn name_in(file: &Path, dir: &Path) -> Option<String> {
    let relative = file.strip_prefix(dir).ok()?;
    let parts: Vec<_> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// `.` and `..` taken out without looking at the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(arguments: &[&str]) -> Vec<String> {
        arguments.iter().map(|a| (*a).to_owned()).collect()
    }

    fn write(root: &Path, name: &str, text: &str) {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in ["tools/hook.mjs", "rules.toml", "bin/run", "node"] {
            write(dir.path(), name, name);
        }
        dir
    }

    #[test]
    fn files_of_the_project_are_pinned_wherever_the_command_names_them() {
        let dir = project();
        let root = dir.path();
        let absolute = root.join("tools").join("hook.mjs");
        let absolute = absolute.to_str().unwrap();
        for (arguments, names) in [
            (vec!["node", "tools/hook.mjs"], vec!["tools/hook.mjs"]),
            (
                vec!["node", "./bin/../tools/hook.mjs"],
                vec!["tools/hook.mjs"],
            ),
            (vec!["node", absolute], vec!["tools/hook.mjs"]),
            (vec!["x", "--rules=rules.toml", "tools"], vec!["rules.toml"]),
            (vec!["bin/run", "-v", ""], vec!["bin/run"]),
            // From `PATH`, not the file of the project with this name.
            (vec!["node", "../outside", "missing"], vec![]),
        ] {
            let command = command(&arguments);
            let pins = pin_files([(command.clone(), Path::new(""))], root);
            assert_eq!(pins.keys().collect::<Vec<_>>(), names, "{arguments:?}");
            let changed = changed_file(&command, Path::new(""), root, root, &pins);
            assert_eq!(changed, None);
        }
    }

    /// A server has a working directory of its own; the names stay relative to the project.
    #[test]
    fn paths_are_taken_from_the_directory_the_command_starts_in() {
        let dir = project();
        let root = dir.path();
        let command = command(&["./hook.mjs", "--rules=../rules.toml"]);
        for tools in [PathBuf::from("tools"), root.join("tools")] {
            let pins = pin_files([(command.clone(), tools.as_path())], root);
            let names: Vec<_> = pins.keys().collect();
            assert_eq!(names, ["rules.toml", "tools/hook.mjs"]);
            write(root, "tools/hook.mjs", tools.to_str().unwrap());
            let changed = changed_file(&command, &tools, root, root, &pins);
            assert_eq!(changed.as_deref(), Some("tools/hook.mjs"));
        }
    }

    #[test]
    fn a_changed_removed_or_new_file_is_named() {
        let dir = project();
        let root = dir.path();
        let command = command(&["node", "tools/hook.mjs", "tools/later.json"]);
        let pins = pin_files([(command.clone(), Path::new(""))], root);
        let changed = || changed_file(&command, Path::new(""), root, root, &pins);
        assert_eq!(changed(), None);
        write(root, "tools/later.json", "{}");
        assert_eq!(changed().as_deref(), Some("tools/later.json"));
        write(root, "tools/hook.mjs", "other");
        assert_eq!(changed().as_deref(), Some("tools/hook.mjs"));
        std::fs::remove_file(root.join("tools/hook.mjs")).unwrap();
        assert_eq!(changed().as_deref(), Some("tools/hook.mjs"));
    }

    /// The OS takes `..` from the directory a link leads to: another file with the same name and
    /// place in the command, for a hook (from the root) and for a server with a `cwd`.
    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_a_directory_does_not_bring_another_file() {
        let dir = project();
        let root = dir.path();
        for name in ["server.py", "other/server.py", "other/dir/x"] {
            write(root, name, name);
        }
        let commands = [
            (command(&["python", "tools/../server.py"]), Path::new("")),
            (command(&["python", "../server.py"]), Path::new("tools")),
            // Outside of the project until the link is there.
            (command(&["python", "../../server.py"]), Path::new("tools")),
        ];
        let pins = pin_files(commands.clone(), root);
        assert_eq!(pins.keys().collect::<Vec<_>>(), ["server.py"]);
        for (command, dir) in &commands {
            assert_eq!(changed_file(command, dir, root, root, &pins), None);
        }
        std::fs::rename(root.join("tools"), root.join("old")).unwrap();
        std::os::unix::fs::symlink(root.join("other/dir"), root.join("tools")).unwrap();
        assert!(pin_files(commands[..2].to_vec(), root).is_empty());
        for (command, dir) in &commands[..2] {
            let changed = changed_file(command, dir, root, root, &pins);
            assert_eq!(changed.as_deref(), Some("server.py"), "{command:?}");
        }
        let (command, dir) = &commands[2];
        let changed = changed_file(command, dir, root, root, &FilePins::new());
        assert_eq!(changed.as_deref(), Some("server.py"));
    }

    /// `.venv/bin/python` is a link out of the project: pinned by the content behind it.
    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_project_is_compared_by_content() {
        let (dir, outside) = (project(), project());
        let root = dir.path();
        std::os::unix::fs::symlink(outside.path().join("bin/run"), root.join("bin/link")).unwrap();
        let command = command(&["bin/link"]);
        let pins = pin_files([(command.clone(), Path::new(""))], root);
        assert_eq!(pins.keys().collect::<Vec<_>>(), ["bin/link"]);
        let changed = || changed_file(&command, Path::new(""), root, root, &pins);
        assert_eq!(changed(), None);
        std::fs::remove_file(root.join("bin/link")).unwrap();
        let other = outside.path().join("rules.toml");
        std::os::unix::fs::symlink(other, root.join("bin/link")).unwrap();
        assert_eq!(changed().as_deref(), Some("bin/link"));
    }

    /// An agent's copy of the project is judged by its own files.
    #[test]
    fn a_copy_of_the_project_is_compared_with_the_pins_of_the_original() {
        let (original, copy) = (project(), project());
        let command = command(&["node", "tools/hook.mjs"]);
        let pins = pin_files([(command.clone(), Path::new(""))], original.path());
        let changed = || changed_file(&command, Path::new(""), copy.path(), original.path(), &pins);
        assert_eq!(changed(), None);
        write(copy.path(), "tools/hook.mjs", "other");
        assert_eq!(changed().as_deref(), Some("tools/hook.mjs"));
    }
}
