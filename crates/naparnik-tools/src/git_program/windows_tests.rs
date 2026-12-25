#![cfg(test)]
//! The layout of mise on Windows, made of empty files: a shim there is a program named `git.exe`.

use super::*;
use std::fs;
use std::os::windows::fs::OpenOptionsExt as _;

/// `mise` in a temporary directory with a shim for git, and a project beside it.
struct Layout {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    shims: PathBuf,
    installed: PathBuf,
}

impl Layout {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let layout = Self {
            _tmp: tmp,
            project: root.join("project"),
            shims: root.join("mise").join("shims"),
            installed: root.join("mise").join("installs").join("git"),
        };
        for dir in [&layout.project, &layout.shims, &layout.installed] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(layout.shims.join(NAME), "shim").unwrap();
        layout
    }

    /// Puts a git into the directory `place` of the installation `version`, and gives its path.
    fn install(&self, version: &str, place: &str) -> PathBuf {
        let dir = self.installed.join(version).join(place);
        fs::create_dir_all(&dir).unwrap();
        let git = dir.join(NAME);
        fs::write(&git, "git").unwrap();
        git
    }

    fn find(&self, closed: &[PathBuf]) -> Result<PathBuf, ProgramError> {
        let path = Some(self.shims.as_os_str());
        find(path, &self.project, &self.project, closed)
    }
}

#[test]
fn a_shim_that_is_a_program_gives_way_to_the_one_installed_git() {
    let layout = Layout::new();
    assert_eq!(layout.find(&[]), Err(ProgramError::Mise));
    let in_bin = layout.install("1", "bin");
    assert_eq!(layout.find(&[]), Ok(in_bin));
    let in_cmd = layout.install("1", "cmd");
    // mise writes an alias of a version as a file.
    fs::write(layout.installed.join("latest"), ".\\1").unwrap();
    assert_eq!(layout.find(&[]), Ok(in_cmd));
    layout.install("2", "cmd");
    assert_eq!(layout.find(&[]), Err(ProgramError::Mise));
}

#[test]
fn an_installed_git_that_commands_may_write_is_not_taken() {
    let layout = Layout::new();
    let git = layout.install("1", "cmd");
    let refused = layout.find(&[git.parent().unwrap().to_owned()]);
    assert_eq!(refused, Err(ProgramError::Mise));
    let refused = layout.find(std::slice::from_ref(&layout.shims));
    assert!(matches!(refused, Err(ProgramError::Writable(_))));
}

/// With the mark of mise and no installations beside it nothing is known about the real git. A
/// directory of the same name without either belongs to another program.
#[test]
fn a_marked_directory_without_installations_is_refused() {
    let layout = Layout::new();
    let shims = layout.project.with_file_name("other").join("shims");
    fs::create_dir_all(&shims).unwrap();
    let git = shims.join(NAME);
    fs::write(&git, "shim").unwrap();
    let project = &layout.project;
    let look = || find(Some(shims.as_os_str()), project, project, &[]);
    assert_eq!(look(), Ok(git));
    fs::write(shims.join(".mode"), "exe").unwrap();
    assert_eq!(look(), Err(ProgramError::Mise));
}

/// A directory the user has renamed is known by what mise writes into its mark. One of another program
/// with a file of that name is not taken for it.
#[test]
fn a_directory_of_another_name_is_of_mise_only_by_the_text_of_its_mark() {
    let layout = Layout::new();
    let dir = layout.project.with_file_name("other").join("tools");
    fs::create_dir_all(&dir).unwrap();
    let git = dir.join(NAME);
    fs::write(&git, "git").unwrap();
    let project = &layout.project;
    let look = || find(Some(dir.as_os_str()), project, project, &[]);
    for text in ["", "release", "exe2"] {
        fs::write(dir.join(".mode"), text).unwrap();
        assert_eq!(look(), Ok(git.clone()), "{text}");
    }
    for mode in ["exe", "file", "hardlink", "symlink", "incomplete\n"] {
        fs::write(dir.join(".mode"), mode).unwrap();
        assert_eq!(look(), Err(ProgramError::Mise), "{mode}");
    }
}

/// A mark that cannot be read may be of mise. Of a long one only the start is read.
#[test]
fn a_mark_that_cannot_be_read_is_taken_for_one_of_mise() {
    let layout = Layout::new();
    let dir = layout.project.with_file_name("other").join("tools");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(NAME), "git").unwrap();
    let project = &layout.project;
    let look = || find(Some(dir.as_os_str()), project, project, &[]);
    let mark = dir.join(".mode");
    // What stands past the start does not count.
    fs::write(&mark, format!("exe{}release", " ".repeat(64))).unwrap();
    assert_eq!(look(), Err(ProgramError::Mise));
    fs::write(&mark, "release").unwrap();
    // While it is open and shared with no one, it cannot be opened again.
    let mut alone = fs::OpenOptions::new();
    let _held = alone.read(true).share_mode(0).open(&mark).unwrap();
    assert_eq!(look(), Err(ProgramError::Mise));
}
