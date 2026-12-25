#![cfg(test)]

use super::*;
use std::fs;
use std::os::unix::fs::symlink;

#[test]
fn a_mise_shim_selects_one_checked_git_without_starting_mise() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let project = root.join("project");
    let shims = root.join("mise/shims");
    let mise = root.join("bin/mise");
    let installed = root.join("mise/installs/git");
    let bin = installed.join("1/bin");
    for dir in [&project, &shims, &root.join("bin"), &bin] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(&mise, "").unwrap();
    fs::write(installed.join(".mise.backend.toml"), "").unwrap();
    symlink("../../bin/mise", shims.join(NAME)).unwrap();
    let lookup = |closed: &[PathBuf]| find(Some(shims.as_os_str()), &project, &project, closed);
    assert!(lookup(&[]).unwrap_err().to_string().contains("mise"));
    let git = bin.join(NAME);
    fs::write(&git, "").unwrap();
    symlink("1", installed.join("latest")).unwrap();
    assert_eq!(lookup(&[]).unwrap(), git);
    for dir in [shims.as_path(), mise.parent().unwrap(), bin.as_path()] {
        assert!(lookup(&[dir.to_owned()]).is_err(), "{}", dir.display());
    }
    let other = installed.join("2/bin");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join(NAME), "").unwrap();
    assert!(lookup(&[]).unwrap_err().to_string().contains("mise"));
}

#[test]
fn neither_end_of_a_git_link_may_be_in_the_project() {
    let tmp = tempfile::tempdir().unwrap();
    let (project, bin) = (tmp.path().join("project"), tmp.path().join("bin"));
    for (dir, target) in [(&project, &bin), (&bin, &project)] {
        fs::create_dir_all(dir).unwrap();
        fs::create_dir_all(target).unwrap();
        fs::write(target.join("mise"), "").unwrap();
        symlink(target.join("mise"), dir.join(NAME)).unwrap();
        let found = find(Some(dir.as_os_str()), &project, &project, &[]);
        assert!(
            matches!(found, Err(ProgramError::InProject(_))),
            "{found:?}"
        );
    }
}

#[test]
fn a_mise_installation_cannot_select_a_git_in_the_project() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let project = root.join("project");
    let shims = root.join("shims");
    let bin = root.join("installs/git/1/bin");
    for dir in [&project, &shims, &bin] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(root.join("mise"), "").unwrap();
    symlink("../mise", shims.join(NAME)).unwrap();
    let lookup = || find(Some(shims.as_os_str()), &project, &project, &[]);
    fs::write(bin.join(NAME), "").unwrap();
    assert_eq!(lookup().unwrap(), bin.join(NAME).canonicalize().unwrap());
    fs::rename(bin.join(NAME), bin.join("old")).unwrap();
    fs::write(project.join(NAME), "").unwrap();
    symlink(project.join(NAME), bin.join(NAME)).unwrap();
    assert_eq!(lookup(), Err(ProgramError::Mise));
}
