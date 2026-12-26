use std::fs;

use super::*;

/// What git prints for (scope, origin, key and value).
fn listing(entries: &[(&str, &str, &str)]) -> Vec<u8> {
    let entries = entries.iter();
    let texts = entries.map(|(scope, origin, text)| format!("{scope}\0{origin}\0{text}\0"));
    texts.collect::<String>().into_bytes()
}

/// A project `top` and files beside it.
struct Place {
    _tmp: tempfile::TempDir,
    base: PathBuf,
    top: PathBuf,
}

impl Place {
    fn new(files: &[&str]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().to_owned();
        let top = base.join("top");
        fs::create_dir_all(top.join(".git")).unwrap();
        fs::write(top.join(".git/config"), "").unwrap();
        for file in files {
            fs::write(base.join(file), "").unwrap();
        }
        Self {
            _tmp: tmp,
            base,
            top,
        }
    }

    fn find(&self, listed: &[(&str, &str, &str)]) -> Result<Option<Includes>, SettingsError> {
        self.find_in(&listing(listed), &Closed::default(), false)
    }

    fn find_in(
        &self,
        listing: &[u8],
        closed: &Closed,
        is_copied: bool,
    ) -> Result<Option<Includes>, SettingsError> {
        let git_dir = self.top.join(".git");
        let repository = Repository {
            top: &self.top,
            common_dir: &git_dir,
            git_dir: &git_dir,
            closed,
            projects: &[],
            is_copied,
        };
        Includes::find(listing, repository, Mounts::read())
    }

    /// The question about the settings in `file`, a path from `.git`.
    fn list_of(&self, file: &str) -> Vec<String> {
        let path = self.top.join(".git").join(file);
        list_of(&path)
    }

    /// The setting that includes the file `name` by its absolute path.
    fn include(&self, name: &str) -> String {
        format!("include.path\n{}", self.base.join(name).display())
    }
}

fn list_of(path: &Path) -> Vec<String> {
    let path = path.to_str().unwrap();
    let start = ["config", "--file", path, "--no-includes"];
    let form = ["--null", "--show-scope", "--show-origin", "--list"];
    strings(start.into_iter().chain(form))
}

const CONFIG: &str = "file:.git/config";

fn refused<T>(file: &str) -> Result<T, SettingsError> {
    Err(SettingsError::Include(file.to_owned()))
}

#[test]
fn the_includes_of_the_user_are_no_matter() {
    let place = Place::new(&[]);
    let listed = [
        ("global", "file:/home/.gitconfig", "include.path\n~/shared"),
        ("command", "command line:", "include.path\n/shared"),
        ("local", CONFIG, "core.bare\nfalse"),
        // Git takes neither for an include.
        ("local", CONFIG, "include.other\nx"),
        ("local", CONFIG, "includeif.x\ny"),
    ];
    assert!(place.find(&listed).unwrap().is_none());
}

#[test]
fn every_included_file_is_asked_for() {
    let place = Place::new(&["outer", "inner"]);
    let outer = ("local", CONFIG, "include.path\n../../outer");
    // Git has followed the first include already.
    let nested = "includeif.onbranch:x.path\n~/inner";
    let in_outer = ("local", "file:.git/../../outer", nested);
    let mut includes = place.find(&[outer, in_outer]).unwrap().unwrap();
    assert_eq!(includes.question(), Some(place.list_of("../../outer")));
    let printed = listing(&[("command", "file:outer", nested)]);
    includes.answer(&printed).unwrap();
    let mut expand = vec!["-c", "naparnik.path=~/inner", "config", "--null"];
    expand.extend(["--show-scope", "--show-origin", "--type=path", "--get"]);
    expand.push("naparnik.path");
    assert_eq!(includes.question().unwrap(), expand);
    let inner = place.base.join("inner");
    let path = inner.to_str().unwrap();
    let printed = listing(&[("command", "command line:", path)]);
    includes.answer(&printed).unwrap();
    assert_eq!(includes.question(), Some(list_of(&inner)));
    let hook = "hook.a.command\nx";
    let printed = listing(&[("command", "file:inner", hook)]);
    includes.answer(&printed).unwrap();
    assert_eq!(includes.question(), None);
    let settings = listing(&[("local", "file:", nested), ("local", "file:", hook)]);
    assert_eq!(includes.settings(), settings);

    // The next list may have what was looked at, and nothing else.
    let origin = format!("file:{path}");
    let in_inner = ("local", origin.as_str(), hook);
    let user = ("global", "file:/other", "include.path\nnew");
    let known = [outer, in_outer, in_inner, user];
    includes.check(&listing(&known)).unwrap();
    fs::write(place.base.join("new"), "").unwrap();
    for (origin, text, named) in [
        (CONFIG, "include.path\n../../new", "../../new"),
        (origin.as_str(), "include.path\nnew", "new"),
        ("file:../new", "core.abbrev\n12", "../new"),
        ("file:../none", "core.abbrev\n12", "../none"),
        ("command line:", "core.abbrev\n12", ""),
    ] {
        let listed = [outer, ("local", origin, text)];
        assert_eq!(includes.check(&listing(&listed)), refused(named));
    }
}

/// The repository may have a setting of the name that the question uses.
#[test]
fn only_the_answer_for_the_option_is_taken() {
    let place = Place::new(&["inner"]);
    let path = place.base.join("inner");
    let path = path.to_str().unwrap();
    let ask = || {
        let include = ("local", CONFIG, "include.path\n~/inner");
        place.find(&[include]).unwrap().unwrap()
    };
    let right = ("command", "command line:", path);
    ask().answer(&listing(&[right])).unwrap();
    let wrong = ("local", CONFIG, path);
    for printed in [vec![], vec![wrong], vec![right, right]] {
        assert_eq!(ask().answer(&listing(&printed)), refused("~/inner"));
    }
}

#[test]
fn an_include_that_names_no_file_is_refused() {
    let place = Place::new(&[]);
    for (text, file) in [("include.path", "include.path"), ("include.path\n", "")] {
        let found = place.find(&[("local", CONFIG, text)]);
        assert_eq!(found.map(|_| ()), refused(file));
    }
    let bytes = b"local\0file:.git/config\0include.path\nx\xff\0";
    let found = place.find_in(bytes, &Closed::default(), false);
    assert_eq!(found.map(|_| ()), refused("x\u{fffd}"));
}

/// What commands may write, the data of the program and the project, whether the file is there or not.
#[test]
fn a_file_in_a_closed_directory_is_refused() {
    let place = Place::new(&[]);
    let dir = place.base.join("dir");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("file"), "").unwrap();
    let writable = Closed {
        writable: vec![dir.clone()],
        ..Closed::default()
    };
    let data = Closed {
        data: dir,
        ..Closed::default()
    };
    for file in ["../../dir/file", "../../dir/none"] {
        let text = format!("include.path\n{file}");
        let listed = listing(&[("local", CONFIG, &text)]);
        let find = |closed: &Closed| place.find_in(&listed, closed, true).map(|_| ());
        assert_eq!(find(&Closed::default()), Ok(()));
        assert_eq!(find(&writable), refused(file));
        assert_eq!(find(&data), refused(file));
    }
    let found = place.find(&[("local", CONFIG, "include.path\n../file")]);
    assert_eq!(found.map(|_| ()), refused("../file"));
}

/// The other name may be anywhere.
#[test]
fn a_file_with_another_name_is_refused() {
    let place = Place::new(&["file"]);
    let find = || {
        let found = place.find(&[("local", CONFIG, "include.path\n../../file")]);
        found.map(|_| ())
    };
    assert_eq!(find(), Ok(()));
    let file = place.base.join("file");
    fs::hard_link(&file, place.top.join("second")).unwrap();
    let real = file.canonicalize().unwrap();
    assert_eq!(find(), Err(SettingsError::Shared(real)));
}

/// Git copies the settings of a worktree into a new one, and there the path would begin elsewhere.
#[test]
fn a_relative_include_of_a_worktree_is_refused_for_copies() {
    const OF_WORKTREE: &str = "file:.git/config.worktree";
    let place = Place::new(&["file", "top/.git/config.worktree"]);
    let absolute = place.base.join("file");
    let absolute = absolute.to_str().unwrap();
    for (file, is_relative) in [
        ("../../file", true),
        ("../../none", true),
        (absolute, false),
        ("~/file", false),
    ] {
        let text = format!("include.path\n{file}");
        for (origin, is_copied) in [(OF_WORKTREE, true), (OF_WORKTREE, false), (CONFIG, true)] {
            let listed = listing(&[("worktree", origin, &text)]);
            let found = place.find_in(&listed, &Closed::default(), is_copied);
            let is_refused = is_relative && is_copied && origin == OF_WORKTREE;
            let expected = if is_refused { refused(file) } else { Ok(()) };
            assert_eq!(found.map(|_| ()), expected, "{origin} {file} {is_copied}");
        }
    }
}

#[test]
fn an_include_path_is_limited_in_bytes_before_and_after_expansion() {
    let place = Place::new(&[]);
    let path = format!("~/{}", "я".repeat(2047));
    assert_eq!(path.len(), 4096);
    let text = format!("include.path\n{path}");
    let mut includes = place.find(&[("local", CONFIG, &text)]).unwrap().unwrap();
    assert!(includes.question().is_some());
    let longer = format!("{text}x");
    let found = place.find(&[("local", CONFIG, &longer)]);
    assert_eq!(found.map(|_| ()), Err(SettingsError::ManyIncludes));
    let expanded = format!("/home/{}", &path[2..]);
    let printed = listing(&[("command", "command line:", &expanded)]);
    assert_eq!(includes.answer(&printed), Err(SettingsError::ManyIncludes));
}

/// Whether the files are there or not, are the same one, or only git knows their paths.
#[test]
fn every_include_counts() {
    let place = Place::new(&["file"]);
    for text in [
        "include.path\n../../none",
        "include.path\n../../file",
        "include.path\n~/none",
        "includeif.onbranch:none.path\n%(prefix)/none",
    ] {
        let entry = ("local", CONFIG, text);
        assert!(place.find(&[entry; MAX_INCLUDES]).is_ok(), "{text}");
        let found = place.find(&[entry; MAX_INCLUDES + 1]).map(|_| ());
        assert_eq!(found, Err(SettingsError::ManyIncludes), "{text}");
        // One is the include of the file itself.
        for (count, expected) in [
            (MAX_INCLUDES - 1, Ok(())),
            (MAX_INCLUDES, Err(SettingsError::ManyIncludes)),
        ] {
            let outer = place.include("file");
            let mut includes = place.find(&[("local", CONFIG, &outer)]).unwrap().unwrap();
            let inner = text.replace("../../file", "none");
            let printed = vec![("command", "file:x", inner.as_str()); count];
            assert_eq!(includes.answer(&listing(&printed)), expected, "{text}");
        }
    }
}

/// Git ends with an error at the next one.
#[test]
fn files_include_each_other_only_as_deep_as_git_allows() {
    let names: Vec<String> = (0..=MAX_DEPTH).map(|it| format!("file-{it}")).collect();
    let place = Place::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let first = place.include(&names[0]);
    for (depth, expected) in [
        (MAX_DEPTH, Ok(())),
        (MAX_DEPTH + 1, Err(SettingsError::ManyIncludes)),
    ] {
        let mut includes = place.find(&[("local", CONFIG, &first)]).unwrap().unwrap();
        let mut last = Ok(());
        for at in 1..depth {
            assert_eq!(last, Ok(()));
            let file = place.base.join(&names[at - 1]);
            assert_eq!(includes.question(), Some(list_of(&file)));
            let next = place.include(&names[at]);
            last = includes.answer(&listing(&[("command", "file:x", &next)]));
        }
        assert_eq!(last, expected);
    }
}

/// Files that include each other, and a file whose path gets longer each time.
#[test]
fn a_circle_of_includes_is_refused() {
    let place = Place::new(&["one", "two"]);
    let (one, two) = (place.include("one"), place.include("two"));
    let mut includes = place.find(&[("local", CONFIG, &one)]).unwrap().unwrap();
    for (name, next, expected) in [
        ("one", &two, Ok(())),
        ("two", &one, Err(SettingsError::ManyIncludes)),
    ] {
        assert_eq!(includes.question(), Some(list_of(&place.base.join(name))));
        let printed = listing(&[("command", "file:x", next)]);
        assert_eq!(includes.answer(&printed), expected);
    }

    let next = format!("../{}/one", place.base.file_name().unwrap().display());
    let include = format!("include.path\n{next}");
    let mut includes = place.find(&[("local", CONFIG, &one)]).unwrap().unwrap();
    let printed = listing(&[("command", "file:x", &include)]);
    for _ in 1..MAX_DEPTH {
        includes.answer(&printed).unwrap();
    }
    let end = includes.answer(&printed);
    assert_eq!(end, Err(SettingsError::ManyIncludes));
}

/// A file that is included twice is asked for once.
#[test]
fn a_file_is_read_once() {
    let place = Place::new(&["one", "two"]);
    let (one, two) = (place.include("one"), place.include("two"));
    let entry = ("local", CONFIG, one.as_str());
    let mut includes = place.find(&[entry, entry]).unwrap().unwrap();
    assert_eq!(includes.question(), Some(list_of(&place.base.join("one"))));
    let printed = listing(&[("command", "file:x", &two)]);
    includes.answer(&printed).unwrap();
    assert_eq!(includes.question(), Some(list_of(&place.base.join("two"))));
    includes.answer(b"").unwrap();
    assert_eq!(includes.question(), None);
}
