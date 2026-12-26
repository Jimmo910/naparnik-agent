use super::*;

/// A work tree `top`, a directory `open` that commands may write and one `other` that they may not.
struct Place {
    _tmp: tempfile::TempDir,
    base: PathBuf,
}

impl Place {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        for dir in ["top/.git", "open", "other"] {
            fs::create_dir_all(base.join(dir)).unwrap();
        }
        Self { _tmp: tmp, base }
    }

    /// Makes the directory `dir` and gives its path.
    fn dir(&self, dir: &str) -> PathBuf {
        let path = self.base.join(dir);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Makes `top/.git` a file that names `dir`.
    fn point(&self, dir: &str) {
        let pointer = self.base.join("top/.git");
        fs::remove_dir(&pointer).unwrap();
        fs::write(&pointer, format!("gitdir: {dir}\n")).unwrap();
    }

    fn check(&self, git_dir: &Path, common_dir: &Path) -> Result<(), SettingsError> {
        let writable = [self.base.join("open"), self.base.join("missing")];
        let top = self.base.join("top");
        check(&top, git_dir, common_dir, &writable, &[]).map(drop)
    }

    /// [`Self::check`] for one directory with everything.
    fn whole(&self, dir: &str) -> Result<(), SettingsError> {
        let dir = self.dir(dir);
        self.check(&dir, &dir)
    }
}

/// The layouts that git makes itself: an ordinary repository, a linked worktree, a submodule, a
/// separate directory.
#[test]
fn settings_in_a_git_directory_or_outside_are_accepted() {
    let place = Place::new();
    assert_eq!(place.whole("top/.git"), Ok(()));
    for dir in [
        "open/super/.git",
        "open/super/.git/modules/a/modules/b",
        "other/store",
    ] {
        let place = Place::new();
        place.point(&format!("../{dir}"));
        assert_eq!(place.whole(dir), Ok(()), "{dir}");
    }
    for common in ["open/main/.git", "other/bare"] {
        let place = Place::new();
        place.point(&format!("../{common}/worktrees/top"));
        let own = place.dir(&format!("{common}/worktrees/top"));
        fs::write(own.join("commondir"), "../..\n").unwrap();
        assert_eq!(place.check(&own, &place.dir(common)), Ok(()), "{common}");
    }
}

#[test]
fn settings_that_commands_may_write_are_refused() {
    for dir in [
        "top",
        "top/store",
        "top/inner/.git",
        "top/.git/own",
        "open/store",
        "open/main/.git/own",
    ] {
        let place = Place::new();
        let refused = Err(elsewhere(&place.dir(dir)));
        assert_eq!(place.whole(dir), refused, "{dir}");
        let own = place.dir("top/.git");
        assert_eq!(place.check(&own, &place.dir(dir)), refused, "{dir}");
    }
}

/// The common directory is one that a repository of its own would have, or that of a linked worktree.
#[test]
fn an_unusual_common_directory_is_refused() {
    let place = Place::new();
    let own = place.dir("top/.git");
    for dir in ["other/store", "."] {
        let common = place.dir(dir).canonicalize().unwrap();
        assert_eq!(place.check(&own, &common), Err(elsewhere(&common)), "{dir}");
    }
}

/// What the pointer names has to be what git has found.
#[test]
fn a_pointer_to_another_place_is_refused() {
    let place = Place::new();
    place.point("../other/store ");
    let store = place.dir("other/store");
    let refused = place.check(&store, &store);
    assert!(
        matches!(refused, Err(SettingsError::Elsewhere(_))),
        "{refused:?}"
    );
}

/// The files with the settings, and the one that leads to them.
#[test]
fn a_file_with_another_name_is_refused() {
    for name in ["config", "config.worktree", "commondir"] {
        let place = Place::new();
        let file = place.base.join("top/.git").join(name);
        fs::write(&file, "x").unwrap();
        fs::hard_link(&file, place.base.join("top/notes")).unwrap();
        assert_eq!(place.whole("top/.git"), Err(SettingsError::Shared(file)));
    }
    let place = Place::new();
    place.point("../other/store");
    assert_eq!(place.whole("other/store"), Ok(()));
    let pointer = place.base.join("top/.git");
    fs::hard_link(&pointer, place.base.join("top/notes")).unwrap();
    let refused = Err(SettingsError::Shared(pointer));
    assert_eq!(place.whole("other/store"), refused);
}

/// An error in place of the number of names is a refusal of its own, not a second name.
#[test]
fn a_file_is_accepted_only_when_it_is_known_to_have_no_other_name() {
    let file = PathBuf::from("config");
    let at = |count: io::Result<u64>| one_name(file.clone(), count);
    assert_eq!(at(Ok(1)), Ok(()));
    assert_eq!(at(Err(ErrorKind::NotFound.into())), Ok(()));
    assert_eq!(at(Ok(2)), Err(SettingsError::Shared(file.clone())));
    let failed = io::Error::new(ErrorKind::Unsupported, "no such request");
    let refused = SettingsError::Unread {
        file: file.clone(),
        error: "no such request".to_owned(),
    };
    assert_eq!(at(Err(failed)), Err(refused));
}

/// Some disks have no canonical paths: only an ordinary `.git` is accepted there.
#[test]
fn a_project_without_a_canonical_path_has_everything_in_its_git_directory() {
    fn none(_: &Path) -> io::Result<PathBuf> {
        Err(ErrorKind::Unsupported.into())
    }
    let place = Place::new();
    let (top, own) = (place.base.join("top"), place.base.join("top/.git"));
    assert_eq!(check_own_by(&top, none).map(drop), Ok(()));
    let common = own.join("commondir");
    fs::write(&common, ".\n").unwrap();
    assert_eq!(check_own_by(&top, none).map(drop), Err(elsewhere(&common)));
    fs::remove_file(&common).unwrap();
    let config = own.join("config");
    fs::write(&config, "x").unwrap();
    fs::hard_link(&config, top.join("notes")).unwrap();
    let refused = Err(SettingsError::Shared(config));
    assert_eq!(check_own_by(&top, none).map(drop), refused);

    let place = Place::new();
    place.dir("other/store");
    place.point("../other/store");
    let refused = check_own_by(&place.base.join("top"), none);
    assert!(
        matches!(refused, Err(SettingsError::Elsewhere(_))),
        "{refused:?}"
    );
}

/// A repository in the directory for temporary files is accepted in the project and in a directory
/// that the user has opened.
#[test]
fn a_repository_that_only_the_temporary_directory_holds_is_refused() {
    let place = Place::new();
    let [temp, project, opened] = ["temp", "temp/project", "temp/opened"].map(|dir| place.dir(dir));
    let main = place.dir("temp/main/.git");
    let at = |common: &Path, writable: &[PathBuf], projects: &[PathBuf]| {
        check_temp_at(&temp, common, writable, &[], projects)
    };
    let writable = [project.clone(), temp.clone(), opened];
    let refused = Err(SettingsError::Temporary(main.clone()));
    for projects in [&[][..], std::slice::from_ref(&project)] {
        assert_eq!(at(&main, &writable, projects), refused);
    }
    for dir in ["temp/project/.git", "temp/opened/.git", "other/.git"] {
        assert_eq!(at(&place.dir(dir), &writable, &[]), Ok(()), "{dir}");
    }
    // The project is that directory itself; the user has opened the one above; it is not open.
    assert_eq!(at(&main, &writable, std::slice::from_ref(&temp)), Ok(()));
    let above = [temp.clone(), place.base];
    assert_eq!(at(&main, &above, &[]), Ok(()));
    assert_eq!(at(&main, &[project], &[]), Ok(()));
}

/// A directory that was open before closes more and accepts nothing.
#[test]
fn an_earlier_directory_does_not_make_the_temporary_one_acceptable() {
    let place = Place::new();
    let [temp, opened] = ["temp", "temp/opened"].map(|dir| place.dir(dir));
    let main = place.dir("temp/opened/.git");
    let at = |writable: &[PathBuf], earlier: &[PathBuf]| {
        check_temp_at(&temp, &main, writable, earlier, &[])
    };
    let refused = Err(SettingsError::Temporary(main.clone()));
    let [temp_only, opened_only] = [&temp, &opened].map(std::slice::from_ref);
    assert_eq!(at(&[temp.clone(), opened.clone()], &[]), Ok(()));
    assert_eq!(at(temp_only, &[]), refused);
    assert_eq!(at(temp_only, opened_only), refused);
    assert_eq!(at(&[], temp_only), refused);
    assert_eq!(at(&[], opened_only), Ok(()));
    assert_eq!(at(opened_only, temp_only), Ok(()));
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn a_link_in_place_of_the_settings_is_refused() {
        for name in ["config", "config.worktree", "commondir"] {
            let place = Place::new();
            let link = place.base.join("top/.git").join(name);
            symlink(place.base.join("other/file"), &link).unwrap();
            assert_eq!(place.whole("top/.git"), Err(SettingsError::Linked(link)));
        }
    }

    /// Git goes the whole way each time it is started.
    #[test]
    fn a_way_through_a_link_that_commands_may_replace_is_refused() {
        for (link, accepted) in [("top/link", false), ("open/link", false), ("link", true)] {
            let place = Place::new();
            let store = place.dir("other/store");
            symlink(place.base.join("other"), place.base.join(link)).unwrap();
            let way = format!("../{link}/store");
            place.point(&way);
            let refused = elsewhere(&place.base.join("top").join(way));
            let expected = if accepted { Ok(()) } else { Err(refused) };
            assert_eq!(place.check(&store, &store), expected, "{link}");
        }
    }

    #[test]
    fn a_link_in_place_of_the_git_directory_leads_outside() {
        for (target, accepted) in [("other/store", true), ("top/store", false)] {
            let place = Place::new();
            let store = place.dir(target);
            let entry = place.base.join("top/.git");
            fs::remove_dir(&entry).unwrap();
            symlink(&store, &entry).unwrap();
            assert_eq!(place.check(&entry, &entry).is_ok(), accepted, "{target}");
        }
    }
}

#[cfg(windows)]
mod network {
    use super::outside::Outside;
    use super::*;

    /// Canonical paths, as Windows gives them for every spelling of a place.
    #[test]
    fn a_network_drive_is_near_only_for_a_project_on_it() {
        let near = |path: &str, projects: &[&str]| {
            let projects: Vec<PathBuf> = projects.iter().map(PathBuf::from).collect();
            is_near(Path::new(path), &projects)
        };
        let disk = r"\\?\C:\work\project";
        assert!(near(r"\\?\D:\store", &[disk]) && near(r"C:\store", &[disk]));
        for path in [
            r"\\?\UNC\server\share\store",
            r"\\server\share\store",
            r"\\.\pipe\store",
            r"\\?\GLOBALROOT\Device\Mup\server\share",
        ] {
            assert!(!near(path, &[disk]) && !near(path, &[]), "{path}");
        }
        let shared = r"\\?\UNC\server\share\project";
        // The second: a session in a local copy of a project on the network drive.
        for projects in [&[shared][..], &[disk, shared]] {
            assert!(near(r"\\?\UNC\Server\Share\store", projects));
            assert!(near(r"\\?\C:\store", projects));
            for path in [r"\\?\UNC\server\other\store", r"\\?\UNC\else\share\store"] {
                assert!(!near(path, projects), "{path}");
            }
        }
    }

    /// `path`, a canonical one on a disk of this computer, through the network: Windows shares each
    /// disk with administrators.
    fn shared(path: &Path) -> PathBuf {
        let path = path.to_str().unwrap().strip_prefix(r"\\?\").unwrap();
        let (disk, rest) = path.split_once(':').unwrap();
        PathBuf::from([r"\\localhost\", disk, "$", rest].concat())
    }

    /// The copy is on a disk of this computer, its settings are in the project on a network drive.
    #[test]
    fn a_local_copy_may_have_its_settings_on_the_network_drive_of_the_project() {
        let place = Place::new();
        let copy = place.dir("copy");
        let project = shared(&place.base.join("top"));
        if !project.is_dir() {
            // Not an administrator. The runners of CI are.
            assert!(std::env::var_os("CI").is_none(), "{}", project.display());
            eprintln!("skipped: no {}", project.display());
            return;
        }
        let local = place.dir("top/.git/worktrees/copy");
        fs::write(local.join("commondir"), "../..\n").unwrap();
        let common = project.join(".git");
        let own = common.join("worktrees").join("copy");
        fs::write(copy.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();

        let writable = [place.base.join("open")];
        let in_project =
            |projects: &[PathBuf]| check(&copy, &own, &common, &writable, projects).map(drop);
        assert_eq!(in_project(std::slice::from_ref(&project)), Ok(()));
        // A session in a copy.
        assert_eq!(in_project(&[copy.clone(), project]), Ok(()));
        let refused = Err(SettingsError::Network(common.canonicalize().unwrap()));
        assert_eq!(in_project(&[place.base.join("other")]), refused);
        // What git calls the top is not the project.
        let (top, project) = (shared(&copy), [copy.clone()]);
        assert_eq!(
            check(&top, &own, &common, &writable, &project).map(drop),
            refused
        );

        // An included file, there or not, is on the drive of the project or on a local disk.
        fs::write(place.base.join("other/file"), "").unwrap();
        for name in ["file", "none"] {
            let file = shared(&place.base.join("other")).join(name);
            for (project, accepted) in [(&copy, false), (&shared(&place.base.join("top")), true)] {
                let projects = std::slice::from_ref(project);
                let outside = Outside::new(&copy, &writable, projects).unwrap();
                let found = outside.find(&own, &file);
                assert_eq!(found.is_some(), accepted, "{name} {}", project.display());
            }
        }
    }
}
