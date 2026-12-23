//! The renames one by one: what a running command could put in the way between two steps is put
//! there by the test.

use std::os::unix::fs::symlink;

use super::*;

const EVIL: &str = "[core]\n\tfsmonitor = \"touch x\"\n";

/// (guard, git root, a directory outside it), resolved.
fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let (root, outside) = (base.join("proj"), base.join("outside"));
    fs::create_dir(&root).unwrap();
    fs::create_dir(&outside).unwrap();
    (tmp, root, outside)
}

fn plant(git: &Path) {
    fs::create_dir_all(git).unwrap();
    fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(git.join("config"), EVIL).unwrap();
}

/// The repository at `location` is the user's, as it is now.
fn own(location: &Path) -> Own {
    let findings = git_config::location_findings(location);
    let mut own = Own::default();
    own.learn(&[(location.to_path_buf(), findings)].into(), |_| false);
    own
}

/// The check after the rename: the user's repository that took the name after the check before it
/// gets its name back; without that knowledge the same entry is renamed.
#[test]
fn a_renamed_repository_of_the_user_gets_its_name_back() {
    let (_tmp, root, _) = dirs();
    let git = root.join(".git");
    plant(&git);
    let dir = Dir::open(&root).unwrap();
    let own = own(&git);
    let other = id_at(&root);
    assert!(dir.hide(".git", other, &own).is_err());
    assert!(git.join("HEAD").is_file());
    assert!(!root.join(".git.naparnik-blocked").exists());
    assert!(matches!(
        block(std::slice::from_ref(&root), &git, &own),
        (renamed, Outcome::Own) if renamed.is_empty()
    ));
    let hidden = dir.hide(".git", other, &Own::default()).unwrap();
    assert_eq!(hidden.name, ".git.naparnik-blocked");
    assert!(!git.exists());
}

/// Another directory under the new name, put there right after the rename, keeps its `HEAD`: the
/// user's bare repository, and also one nobody knows.
#[test]
fn a_directory_put_under_the_new_name_is_left_alone() {
    let (_tmp, root, _) = dirs();
    let (git, bare) = (root.join(".git"), root.join("bare"));
    plant(&git);
    plant(&bare);
    let dir = Dir::open(&root).unwrap();
    let own = own(&bare);
    let hidden = dir.hide(".git", id_at(&git), &own).unwrap();
    let blocked = root.join(&hidden.name);
    fs::rename(&blocked, root.join("away")).unwrap();
    fs::rename(&bare, &blocked).unwrap();
    for own in [&own, &Own::default()] {
        let mut renamed = Vec::new();
        assert!(dir.hide_inside(&hidden, own, &mut renamed).is_err());
        assert_eq!(renamed, []);
        assert!(blocked.join("HEAD").is_file());
    }
}

/// A `HEAD` that is gone when its turn comes stops nothing: the others are hidden, and the
/// directory is listed again.
#[test]
fn a_vanished_head_is_looked_for_again() {
    let (_tmp, root, _) = dirs();
    plant(&root);
    let dir = Dir::open(&root).unwrap();
    let mut renamed = Vec::new();
    let names = ["gone".to_owned(), "HEAD".to_owned()];
    dir.hide_each(&names, &Own::default(), &mut renamed)
        .unwrap();
    assert_eq!(renamed.len(), 1, "{renamed:?}");
    assert!(!root.join("HEAD").exists());
}

/// The way without `RENAME_NOREPLACE`: it replaces nothing, and the empty entry that takes the name
/// goes when the rename fails (a directory cannot be moved into itself).
#[test]
fn a_failed_rename_leaves_no_empty_entry() {
    let (_tmp, root, _) = dirs();
    let (dir, file) = (root.join("dir"), root.join("file"));
    fs::create_dir(&dir).unwrap();
    fs::write(&file, "file").unwrap();
    assert!(rename_over_empty(&dir, &dir.join("sub")).is_err());
    assert!(!dir.join("sub").exists());
    assert!(rename_over_empty(&file, &dir).is_err());
    assert!(rename_over_empty(&dir, &file).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "file");
    rename_over_empty(&file, &root.join("file-2")).unwrap();
    rename_over_empty(&dir, &root.join("dir-2")).unwrap();
    assert_eq!(fs::read_to_string(root.join("file-2")).unwrap(), "file");
    assert!(root.join("dir-2").is_dir() && !file.exists() && !dir.exists());
}

/// A rename replaces neither a file nor an empty directory.
#[test]
fn a_rename_never_replaces() {
    let (_tmp, root, _) = dirs();
    for name in ["file", "taken-file"] {
        fs::write(root.join(name), name).unwrap();
    }
    for name in ["dir", "taken-dir"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    assert!(rename_new(&root.join("file"), &root.join("taken-file")).is_err());
    assert!(rename_new(&root.join("dir"), &root.join("taken-dir")).is_err());
    assert_eq!(fs::read_to_string(root.join("file")).unwrap(), "file");
    let taken = fs::read_to_string(root.join("taken-file")).unwrap();
    assert_eq!(taken, "taken-file");
    assert!(root.join("dir").is_dir());
}

/// A link that replaced a directory of the location, or a path outside the roots, leads nowhere:
/// nothing outside is renamed, and the location is not called safe.
#[test]
fn nothing_outside_the_roots_is_renamed() {
    let (_tmp, root, outside) = dirs();
    plant(&outside.join(".git"));
    plant(&outside.join("bare"));
    symlink(&outside, root.join("link")).unwrap();
    let roots = std::slice::from_ref(&root);
    let locations = [
        root.join("link/.git"),
        root.join("link/bare"),
        root.join("../outside/.git"),
        outside.join(".git"),
    ];
    for location in locations {
        let (renamed, outcome) = block(roots, &location, &Own::default());
        assert_eq!(renamed, [], "{location:?}");
        assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
    }
    assert!(outside.join(".git/HEAD").is_file());
    assert!(outside.join("bare/HEAD").is_file());
}

/// A location that is harmless by the time it is looked at is not renamed and not called safe:
/// what was found there is somewhere else now.
#[test]
fn a_harmless_replacement_stays() {
    let (_tmp, root, _) = dirs();
    let git = root.join(".git");
    plant(&git);
    fs::write(git.join("config"), "[core]\n\tbare = false\n").unwrap();
    let (renamed, outcome) = block(std::slice::from_ref(&root), &git, &Own::default());
    assert_eq!(renamed, []);
    assert!(matches!(outcome, Outcome::Failed(_)), "{outcome:?}");
    assert!(git.join("HEAD").is_file());
}

/// The rename happens in the directory that was checked, not in the one that has its path now.
#[cfg(target_os = "linux")]
#[test]
fn an_open_directory_is_renamed_in_wherever_it_went() {
    let (_tmp, root, outside) = dirs();
    plant(&root.join("a/.git"));
    plant(&outside.join(".git"));
    let dir = Dir::reach(std::slice::from_ref(&root), &root.join("a")).unwrap();
    fs::rename(root.join("a"), root.join("moved")).unwrap();
    symlink(&outside, root.join("a")).unwrap();
    dir.hide(".git", None, &Own::default()).unwrap();
    assert!(root.join("moved/.git.naparnik-blocked").is_dir());
    assert!(!root.join("moved/.git").exists());
    assert!(outside.join(".git/HEAD").is_file());
}
