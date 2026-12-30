use super::*;

/// A work tree `top` with a `.git`, a directory `open` that commands may write, one `later` that they
/// may write once it is there, and one `other` that is outside.
struct Place {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    outside: Outside,
}

impl Place {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        // On Windows without the `\\?\` form, in which `..` and `/` mean nothing.
        let base = if cfg!(unix) {
            tmp.path().canonicalize().unwrap()
        } else {
            tmp.path().to_owned()
        };
        for dir in ["top", "top/.git", "open", "other"] {
            fs::create_dir_all(base.join(dir)).unwrap();
            fs::write(base.join(dir).join("file"), "").unwrap();
        }
        let writable = [base.join("open"), base.join("later/deep")];
        let outside = Outside::new(&base.join("top"), &writable, &[]).unwrap();
        Self {
            _tmp: tmp,
            base,
            outside,
        }
    }

    /// What an absolute path finds, `name` being one from [`Self::base`].
    fn find(&self, name: &str) -> Option<Found> {
        self.outside.find(&self.base, &self.base.join(name))
    }

    /// What a relative path in the settings of `top` finds.
    fn find_from_git(&self, file: &str) -> Option<Found> {
        self.outside
            .find(&self.base.join("top/.git"), Path::new(file))
    }

    fn file(&self, name: &str) -> Option<Found> {
        let real = self.base.join(name).canonicalize().unwrap();
        Some(Found::File(real))
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_include_can_reach_an_uncovered_root_while_leaving_the_project() {
    use crate::git_place::linux::Table;

    let over = "3 1 0:3 / / rw - nfs server.invalid:/other rw\n";
    for extra in ["", over] {
        let input = format!(
            "1 0 8:1 / / rw - ext4 disk rw\n\
             2 1 8:2 / /home rw - ext4 disk rw\n{extra}"
        );
        let place = Place::new();
        let mut outside = place.outside.with_mounts(Mounts {
            table: Table::read(input.as_bytes()),
        });
        for top in ["/home/project", "/home"] {
            outside.open.top = PathBuf::from(top);
            let mut way = Way {
                at: PathBuf::from("/home/project/.git"),
                rest: steps(Path::new("../../../etc/shared")).unwrap().1,
                links: 0,
            };
            let result = outside.leave_project(&mut way).and_then(|()| {
                if matches!(way.rest.last(), Some(Step::Up)) {
                    way.rest.pop();
                    outside.up(&mut way)?;
                }
                Ok(())
            });
            assert_eq!(way.at, Path::new("/"));
            if extra.is_empty() {
                assert!(result.is_ok());
            } else {
                assert!(matches!(result, Err(Refusal::UnknownDisk(path)) if path == way.at));
            }
        }
    }
}

#[test]
fn a_file_outside_is_found_whether_it_is_there_or_not() {
    let place = Place::new();
    let there = place.file("other/file");
    for name in ["other/file", "other/./file", "other/../other/file"] {
        assert_eq!(place.find(name), there, "{name}");
    }
    assert_eq!(place.find_from_git("../../other/file"), there);
    for name in ["other/none", "none", "none/none", "later-too/none"] {
        assert_eq!(place.find(name), Some(Found::Nothing), "{name}");
        let relative = format!("../../{name}");
        let found = place.find_from_git(&relative);
        assert_eq!(found, Some(Found::Nothing), "{relative}");
    }
}

/// Also a name that is not there yet, and a way that only passes through such a directory.
#[test]
fn what_commands_may_write_is_not_outside() {
    let place = Place::new();
    for name in [
        "top/file",
        "top/.git/file",
        "top/none",
        "open/file",
        "open/none",
        "open/none/none",
        "open/../other/file",
        "top/.git/../../other/file",
        "later/none",
        "later/deep/none",
        "LATER/none",
        "l\u{e4}ter/none",
        "none/../other/file",
    ] {
        assert_eq!(place.find(name), None, "{name}");
    }
    for file in ["file", "none", "../file", "../../open/file", "../none/none"] {
        assert_eq!(place.find_from_git(file), None, "{file}");
    }
}

#[test]
fn only_a_file_is_found() {
    let place = Place::new();
    assert_eq!(place.find("other"), None);
    assert_eq!(place.find_from_git(""), None);
}

/// Where the file system tells capital letters from small ones, it is another one, which is not there.
#[test]
fn another_spelling_of_a_directory_is_the_same_directory() {
    let place = Place::new();
    for name in ["TOP/file", "TOP/none", "OPEN/file", "OPEN/none"] {
        let is_same = place.base.join(name).parent().unwrap().exists();
        let expected = (!is_same).then_some(Found::Nothing);
        assert_eq!(place.find(name), expected, "{name}");
    }
}

/// A relative path begins in the project. Above it every directory on the way counts.
#[test]
fn a_way_up_leads_through_no_directory_that_commands_may_write() {
    let place = Place::new();
    let top = place.base.join("open/top");
    fs::create_dir_all(top.join(".git")).unwrap();
    let there = place.file("other/file");
    let open = [place.base.join("open")];
    for (writable, expected) in [(&[][..], &there), (&open[..], &None)] {
        let outside = Outside::new(&top, writable, &[]).unwrap();
        let found = outside.find(&top.join(".git"), Path::new("../../../other/file"));
        assert_eq!(found, *expected);
        // The settings of a copy are in its original.
        let (copy, original) = (place.base.join("other"), [top.clone()]);
        let closed = [writable, &original[..]].concat();
        let outside = Outside::new(&copy, &closed, &original).unwrap();
        let found = outside.find(&top.join(".git"), Path::new("../../../file"));
        let expected = expected.as_ref().map(|_| Found::Nothing);
        assert_eq!(found, expected);
    }
}

/// Here the paths of the directories that commands may write are lost, as if they had been reached by
/// other names, and only their numbers are left.
#[cfg(unix)]
#[test]
fn a_directory_is_known_by_its_number_too() {
    let mut place = Place::new();
    place.outside.open = Open {
        top: PathBuf::from("/none"),
        writable: Vec::new(),
    };
    for name in ["top/file", "top/none", "open/file", "open/none"] {
        assert_eq!(place.find(name), None, "{name}");
    }
    assert_eq!(place.find("other/file"), place.file("other/file"));
    place.outside.ids.clear();
    assert_eq!(place.find("top/file"), place.file("top/file"));
}

/// The disk with the files of the user has a second place in the file system of macOS.
#[cfg(target_os = "macos")]
#[test]
fn another_way_to_a_directory_leads_to_the_same_directory() {
    let place = Place::new();
    let again = |name: &str| {
        let base = place.base.strip_prefix("/").unwrap();
        Path::new("/System/Volumes/Data").join(base).join(name)
    };
    assert!(again("top/file").is_file());
    for (name, accepted) in [
        ("top/file", false),
        ("open/none", false),
        ("other/file", true),
    ] {
        let found = place.outside.find(&place.base, &again(name));
        assert_eq!(found.is_some(), accepted, "{name}");
    }
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A link outside is followed, and all of what it leads through has to be outside too.
    #[test]
    fn a_link_is_followed_only_outside() {
        let place = Place::new();
        let link = |target: &str, name: &str| {
            symlink(place.base.join(target), place.base.join(name)).unwrap();
        };
        link("other", "dir");
        link("other/file", "to-other");
        link("other/none", "to-nothing");
        symlink("../other/file", place.base.join("other/relative")).unwrap();
        link("other", "open/link");
        link("other", "top/link");
        link("open/file", "to-open");
        link("open/none", "to-open-later");
        link("top", "to-top");
        link("open/link/file", "through-open");
        link("loop", "loop");
        let there = place.file("other/file");
        for name in [
            "dir/file",
            "to-other",
            "other/relative",
            "dir/../other/file",
        ] {
            assert_eq!(place.find(name), there, "{name}");
        }
        assert_eq!(place.find("to-nothing"), Some(Found::Nothing));
        for name in [
            "open/link/file",
            "top/link/file",
            "to-open",
            "to-open-later",
            "to-top/none",
            "through-open",
            "loop",
        ] {
            assert_eq!(place.find(name), None, "{name}");
        }
    }

    /// For each process they are other files.
    #[test]
    fn the_files_of_a_process_are_not_found() {
        let place = Place::new();
        for name in ["/dev/stdin", "/dev/fd/0", "/dev/none", "/proc/self/none"] {
            let found = place.outside.find(&place.base, Path::new(name));
            assert_eq!(found, None, "{name}");
        }
    }
}

/// Windows changes such names before it looks for them.
#[cfg(windows)]
#[test]
fn names_that_windows_changes_are_not_found() {
    let place = Place::new();
    for name in [
        "other/file.",
        "other/none ",
        "other/file:part",
        "other./none",
    ] {
        assert_eq!(place.find(name), None, "{name}");
    }
    let file = place.base.join("other/file");
    let (disk, rest) = file.to_str().unwrap().split_at(2);
    for path in [rest, &format!("{disk}file")] {
        let found = place.outside.find(&place.base, Path::new(path));
        assert_eq!(found, None, "{path}");
    }
}
