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
        check(&self.base.join("top"), git_dir, common_dir, &writable)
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

/// Canonical paths, as Windows gives them for every spelling of a place.
#[cfg(windows)]
#[test]
fn a_network_drive_is_near_only_for_a_project_on_it() {
    let disk = Path::new(r"\\?\C:\work\project");
    let near = |path: &str, project: &Path| is_near(Path::new(path), project);
    assert!(near(r"\\?\D:\store", disk) && near(r"C:\store", disk));
    for path in [
        r"\\?\UNC\server\share\store",
        r"\\server\share\store",
        r"\\.\pipe\store",
        r"\\?\GLOBALROOT\Device\Mup\server\share",
    ] {
        assert!(!near(path, disk), "{path}");
    }
    let shared = Path::new(r"\\?\UNC\server\share\project");
    assert!(near(r"\\?\UNC\Server\Share\store", shared));
    assert!(near(r"\\?\C:\store", shared));
    for path in [r"\\?\UNC\server\other\store", r"\\?\UNC\else\share\store"] {
        assert!(!near(path, shared), "{path}");
    }
}
