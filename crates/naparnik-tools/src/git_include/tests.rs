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
        let git_dir = self.top.join(".git");
        let dirs = [git_dir.as_path(), git_dir.as_path()];
        Includes::find(&listing(listed), &self.top, dirs, &[], &[])
    }

    /// The question about the settings in `file`, a path from `.git`.
    fn list_of(&self, file: &str) -> Vec<String> {
        let path = self.top.join(".git").join(file);
        list_of(&path)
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
    let git_dir = place.top.join(".git");
    let dirs = [git_dir.as_path(), git_dir.as_path()];
    let found = Includes::find(bytes, &place.top, dirs, &[], &[]);
    assert_eq!(found.map(|_| ()), refused("x\u{fffd}"));
}

/// Each file is asked for once, also when files include each other, and there is an end to it.
#[test]
fn the_questions_come_to_an_end() {
    let place = Place::new(&["one", "two"]);
    let text = |name: &str| format!("include.path\n{}", place.base.join(name).display());
    let (one, two) = (text("one"), text("two"));
    let mut includes = place.find(&[("local", CONFIG, &one)]).unwrap().unwrap();
    for (name, next) in [("one", &two), ("two", &one)] {
        assert_eq!(includes.question(), Some(list_of(&place.base.join(name))));
        includes
            .answer(&listing(&[("command", "file:x", next)]))
            .unwrap();
    }
    assert_eq!(includes.question(), None);

    // The path of the same file gets longer each time.
    let next = format!("../{}/one", place.base.file_name().unwrap().display());
    let include = format!("include.path\n{next}");
    let mut includes = place.find(&[("local", CONFIG, &one)]).unwrap().unwrap();
    let printed = listing(&[("command", "file:x", &include)]);
    let mut answers = 0;
    let end = loop {
        match includes.answer(&printed) {
            Ok(()) => answers += 1,
            Err(error) => break error,
        }
        assert!(answers < 100);
    };
    assert_eq!(answers, MAX_FILES - 1);
    assert_eq!(end, SettingsError::Include(next));
}
