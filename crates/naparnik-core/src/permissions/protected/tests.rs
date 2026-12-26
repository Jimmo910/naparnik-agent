//! The copy of a project an agent works in, inside the program's own directory. On macOS and
//! Windows the settings and the data share that directory, and the whole of it is protected.

use std::fs;

use super::*;
use crate::permissions::PathVerdict::{self, Inside, Outside, ProjectMeta, Secret};

#[test]
fn direct_access_and_walks_compare_protected_components() {
    let place = place();
    let root = place.project();
    let guard = PathGuard::new(&root, &[root.join("keys/secret")]);
    let walk = guard.walk_check();
    let exact = Path::new("keys/secret/x");
    assert!(walk(exact));
    assert!(guard.is_protected(exact, &root));
    for path in ["\u{212a}eys/\u{17f}ecret", "keys/SE\u{200c}CRET. /x"] {
        let path = Path::new(path);
        let same = crate::permissions::PATHS_CASE_INSENSITIVE;
        assert_eq!(walk(path), same);
        assert_eq!(guard.is_protected(path, &root), same);
    }
    assert!(!walk(Path::new("keys/secrets")));
}

/// Windows opens the same file for them.
#[test]
fn a_name_is_taken_as_the_os_takes_it() {
    for typed in [
        "Catalogs/X.xml",
        "Catalogs/X.xml.",
        "Catalogs/X.xml. .",
        "Catalogs./X.xml ",
        "Catalogs/X.xml::$DATA",
        "./Catalogs/X.xml.:x",
    ] {
        let found = opened(Path::new(typed), true);
        let found = found.strip_prefix(".").unwrap_or(&found);
        assert_eq!(found, Path::new("Catalogs/X.xml"), "{typed}");
        assert_eq!(opened(Path::new(typed), false), Path::new(typed));
    }
    assert_eq!(opened(Path::new("../a/..."), true), Path::new("../a/..."));
}

/// Windows takes `..` out of the text of a path, Unix goes up from where the link before it leads.
#[test]
fn dots_after_a_link_are_taken_as_the_os_takes_them() {
    for (typed, opened) in [
        ("/a/link/../b", "/a/b"),
        ("/a/./b/../../c", "/c"),
        ("/../b", "/b"),
        ("/a/b", "/a/b"),
    ] {
        let found = |windows| without_dots(PathBuf::from(typed), windows);
        assert_eq!(found(true), Path::new(opened), "{typed}");
        assert_eq!(found(false), Path::new(typed));
    }

    let place = place();
    let project = place.project();
    // Without the prefix under which Windows takes the names as they are, as a session has it.
    let plain = |path: &Path| {
        let text = path.to_str().unwrap();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(text))
    };
    let (target, cwd) = (plain(&place.base.join("other")), plain(&project));
    naparnik_testkit::link_dir(&target, &cwd.join("link")).unwrap();
    let typed = Path::new("link/../new.txt");
    fs::write(cwd.join(typed), "x").unwrap();
    let written = if cfg!(windows) {
        project.join("new.txt")
    } else {
        place.base.join("new.txt")
    };
    assert!(written.exists());
    assert_eq!(resolve_path(typed, &cwd), written);
}

struct Place {
    _tmp: tempfile::TempDir,
    base: PathBuf,
}

/// `own` (settings and data) with the copies `naparnik-a` and `naparnik-b` of a repository whose
/// project is `app`, the original `repo/app` and an unrelated `other`.
fn place() -> Place {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    for file in [
        "own/config.toml",
        "own/notes.txt",
        "own/sessions/x.jsonl",
        "own/agents/s/agent-1.patch",
        "own/agents/s/naparnik-a/README.md",
        "own/agents/s/naparnik-a/app/src/a.rs",
        "own/agents/s/naparnik-a/app/.env",
        "own/agents/s/naparnik-a/app/closed/x.rs",
        "own/agents/s/naparnik-b/app/src/a.rs",
        "repo/app/src/a.rs",
        "other/c.rs",
    ] {
        let path = base.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }
    Place { _tmp: tmp, base }
}

impl Place {
    /// The project in the copy of the agent.
    fn project(&self) -> PathBuf {
        self.base.join("own/agents/s/naparnik-a/app")
    }

    fn session_guard(&self) -> PathGuard {
        let protected = [
            self.base.join("own"),
            self.base.join("own/notes.txt"),
            self.project().join("closed"),
        ];
        PathGuard::new(&self.base.join("repo/app"), &protected)
    }

    fn guard(&self) -> PathGuard {
        let project = self.project();
        self.session_guard()
            .for_copy(&project, project.parent().unwrap())
    }

    /// Reading and writing of each path (relative to the project in the copy, or absolute).
    fn check(&self, table: &[(&str, PathVerdict, PathVerdict)]) {
        let guard = self.guard();
        for (path, read, write) in table {
            let verdict = |write| guard.check(Path::new(path), &self.project(), write);
            assert_eq!(verdict(false), *read, "read {path}");
            assert_eq!(verdict(true), *write, "write {path}");
            let protected = guard.is_protected(Path::new(path), &self.project());
            assert!(!protected || *read == Secret, "{path}");
        }
    }
}

#[test]
fn only_the_copy_is_open_in_the_protected_directory() {
    let place = place();
    let absolute = |path: &str| place.base.join(path).to_str().unwrap().to_owned();
    let inside = absolute("own/agents/s/naparnik-a/app/src/a.rs");
    let other_copy = absolute("own/agents/s/naparnik-b/app/src/a.rs");
    let original = absolute("repo/app/src/a.rs");
    place.check(&[
        (".", Inside, Inside),
        ("src/a.rs", Inside, Inside),
        ("src/new/b.rs", Inside, Inside),
        (&inside, Inside, Inside),
        ("../../naparnik-a/app/src/a.rs", Inside, Inside),
        // The copy above the project, as above any project.
        ("../README.md", Outside, Outside),
        ("..", Outside, Outside),
        // Closed inside the copy as well.
        (".env", Secret, Secret),
        ("../.env", Secret, Secret),
        ("closed", Secret, Secret),
        ("closed/x.rs", Secret, Secret),
        ("closed/new.rs", Secret, Secret),
        (".git/config", Inside, ProjectMeta),
        // Out of the copy: the rest of the program's directory.
        ("../..", Secret, Secret),
        ("../../agent-1.patch", Secret, Secret),
        ("../../naparnik-b/app/src/a.rs", Secret, Secret),
        (&other_copy, Secret, Secret),
        ("../../naparnik-a2/new.rs", Secret, Secret),
        ("../../../../notes.txt", Secret, Secret),
        ("../../../../config.toml", Secret, Secret),
        ("../../../../new.toml", Secret, Secret),
        ("../../../../sessions/x.jsonl", Secret, Secret),
        ("src/../../../../../notes.txt", Secret, Secret),
        // The original project, and a place that is nobody's.
        (&original, Secret, Secret),
        ("../../../../../repo/app/new.rs", Secret, Secret),
        ("../../../../../other/c.rs", Outside, Outside),
    ]);
}

/// Only an agent has a copy: the session itself stays out of the copies.
#[test]
fn the_copy_is_closed_to_the_session() {
    let place = place();
    let file = place.project().join("src/a.rs");
    for guard in [
        place.session_guard(),
        place.session_guard().for_root(&place.project()),
    ] {
        assert_eq!(guard.check(&file, &place.base, false), Secret);
    }
}

/// A protected place that is the copy itself, not a directory above it, is meant.
#[test]
fn a_protected_copy_stays_closed() {
    let place = place();
    let project = place.project();
    let guard = PathGuard::new(&place.base.join("repo"), std::slice::from_ref(&project));
    let guard = guard.for_copy(&project, &project);
    assert_eq!(guard.check(Path::new("src/a.rs"), &project, false), Secret);
}

#[test]
fn a_walk_of_the_copy_skips_what_is_closed_in_it() {
    let place = place();
    let closed = place.guard().walk_check();
    for (path, expected) in [
        ("src", false),
        ("src/a.rs", false),
        ("closed", true),
        ("closed/x.rs", true),
    ] {
        assert_eq!(closed(Path::new(path)), expected, "{path}");
    }
    let session = place.session_guard().for_root(&place.project());
    assert!(session.walk_check()(Path::new("src/a.rs")));
}

/// Where a link leads decides, not where it lies.
#[cfg(unix)]
#[test]
fn links_do_not_open_what_is_closed() {
    use std::os::unix::fs::symlink;
    let place = place();
    let (own, project) = (place.base.join("own"), place.project());
    for (to, link) in [
        (own.clone(), "to-own"),
        (own.join("notes.txt"), "to-notes"),
        (own.join("agents/s/naparnik-b"), "to-b"),
        (place.base.join("repo/app"), "to-original"),
        (project.join("closed"), "to-closed"),
        (project.join(".env"), "to-env"),
        (project.join("src"), "to-src"),
        (place.base.join("other"), "to-other"),
    ] {
        symlink(to, project.join(link)).unwrap();
    }
    // From the protected directory into the copy.
    symlink(&project, own.join("into")).unwrap();
    place.check(&[
        ("to-own/config.toml", Secret, Secret),
        ("to-own/new.toml", Secret, Secret),
        ("to-notes", Secret, Secret),
        ("to-b/app/src/a.rs", Secret, Secret),
        ("to-original/src/a.rs", Secret, Secret),
        ("to-closed/x.rs", Secret, Secret),
        ("to-env", Secret, Secret),
        ("to-src/../../../agent-1.patch", Secret, Secret),
        ("to-src/a.rs", Inside, Inside),
        ("to-other/c.rs", Outside, Outside),
        ("../../../../into/src/a.rs", Inside, Inside),
        ("../../../../into/closed/x.rs", Secret, Secret),
    ]);
}

/// Windows spells one place in many ways; the resolved one counts.
#[cfg(windows)]
#[test]
fn windows_spellings_of_the_copy() {
    let place = place();
    let shown = |path: &str| crate::permissions::shown_root(&place.base.join(path));
    let inside = shown("own/agents/s/naparnik-a/app/src/a.rs");
    let notes = shown("own/notes.txt");
    let back = |path: &str| path.replace('/', "\\");
    let verbatim = |path: &str| format!(r"\\?\{}", back(path));
    place.check(&[
        (&inside, Inside, Inside),
        (&back(&inside), Inside, Inside),
        (&verbatim(&inside), Inside, Inside),
        (&inside.to_uppercase(), Inside, Inside),
        (&back(&notes), Secret, Secret),
        (&verbatim(&notes), Secret, Secret),
        (&notes.to_uppercase(), Secret, Secret),
    ]);
}
