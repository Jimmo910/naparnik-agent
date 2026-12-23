//! What becomes of a view and the mounts it is put into; the real thing is in
//! `bwrap/tests/real/view.rs`.

use super::*;
use crate::sandbox::bwrap::bwrap_args;

fn paths(list: &[&str]) -> Vec<PathBuf> {
    list.iter().map(PathBuf::from).collect()
}

fn pairs(list: &[(&str, &str)]) -> Vec<(PathBuf, PathBuf)> {
    let pair = |(a, b): &(&str, &str)| (PathBuf::from(a), PathBuf::from(b));
    list.iter().map(pair).collect()
}

/// Nothing is mounted that has no place in the view; what is closed inside it stays closed, and a
/// place inside a closed one is not shown.
#[test]
fn only_what_lies_in_the_view_is_mounted() {
    let mut mounts = BwrapMounts {
        write_roots: paths(&["/h/work/p", "/h/.vault/w"]),
        read_only: paths(&["/h/work/p/.git", "/h/.zshrc"]),
        hidden_files: paths(&["/h/work/p/.env", "/h/.netrc", "/h/.cargo/credentials"]),
        hidden_dirs: paths(&["/h/.ssh", "/h/.vault", "/run/user"]),
        private_tmp: pairs(&[("/s/tmp", "/tmp")]),
        ..BwrapMounts::default()
    };
    let view = View {
        links: pairs(&[
            ("usr/bin", "/bin"),
            ("/real/h", "/link"),
            ("/real/h/x", "/link/x"),
            ("/usr/lib/y", "/usr/y"),
            ("/elsewhere", "/tmp/z"),
        ]),
        dirs: paths(&["/h", "/h/work/p"]),
        shown: paths(&[
            "/usr",
            "/usr/local/bin",
            "/h/.cargo",
            "/h/.ssh/bin",
            "/h/work/p/node_modules/.bin",
        ]),
        ..View::default()
    };
    narrow(&mut mounts, view);
    assert_eq!(mounts.view.shown, paths(&["/usr", "/h/.cargo"]));
    assert_eq!(mounts.view.dirs, paths(&["/h"]));
    assert_eq!(
        mounts.view.links,
        pairs(&[("usr/bin", "/bin"), ("/real/h", "/link")])
    );
    assert_eq!(mounts.read_only, paths(&["/h/work/p/.git"]));
    assert_eq!(
        mounts.hidden_files,
        paths(&["/h/work/p/.env", "/h/.cargo/credentials"])
    );
    assert_eq!(mounts.hidden_dirs, paths(&["/h/.vault"]));
}

/// `readable = ["/"]`: the arguments of before, nothing else is mounted for the view.
#[test]
fn the_whole_file_system_is_one_bind() {
    let mut mounts = BwrapMounts::default();
    let view = View {
        links: pairs(&[("usr/bin", "/bin")]),
        dirs: paths(&["/h"]),
        shown: paths(&["/usr", "/"]),
        ..View::default()
    };
    narrow(&mut mounts, view);
    assert_eq!(mounts.view, View::whole());
    let args = bwrap_args(Path::new("/b"), &mounts, &["true".to_owned()]).unwrap();
    let binds = args.iter().filter(|arg| *arg == "--ro-bind").count();
    assert_eq!(binds, 1, "{args:?}");
    assert!(!args.contains(&"--remount-ro".to_owned()), "{args:?}");
}

#[test]
fn a_wide_place_is_the_home_or_above_it() {
    let home = Some(Path::new("/home/u"));
    for path in ["/", "/home", "/home/u"] {
        assert!(is_wide(Path::new(path), home), "{path}");
    }
    for path in ["/home/u/data", "/home/other", "/srv"] {
        assert!(!is_wide(Path::new(path), home), "{path}");
    }
}

#[test]
fn only_drives_of_windows_are_left_out() {
    assert!(is_windows_drive(Path::new("/mnt/c/Windows/System32")));
    for path in ["/mnt/data/tools/bin", "/mnt", "/usr/bin"] {
        assert!(!is_windows_drive(Path::new(path)), "{path}");
    }
}

/// Only `bin` and `pkg` of a `GOPATH`: its `src` holds projects.
#[cfg(unix)]
#[test]
fn directories_of_tools_come_from_the_environment() {
    let named = |name: &str| match name {
        "GOPATH" => Some(OsString::from("/g/one:/g/two")),
        "CARGO_HOME" => Some(OsString::from("/c")),
        "JAVA_HOME" => Some(OsString::from("not/absolute")),
        _ => None,
    };
    let expected = ["/c", "/g/one/bin", "/g/one/pkg", "/g/two/bin", "/g/two/pkg"];
    assert_eq!(tool_dirs(&named), paths(&expected));
}

/// A link is followed unless it lies in a write root, also when another link leads to it; a loop
/// ends.
#[cfg(unix)]
#[test]
fn a_link_in_a_write_root_is_not_followed() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    for dir in ["p/sub", "other/x"] {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    symlink("../other", base.join("p/link")).unwrap();
    symlink("p/link", base.join("to-link")).unwrap();
    symlink("other", base.join("free")).unwrap();
    symlink("loop", base.join("loop")).unwrap();
    let roots = [base.join("p")];
    let real = |path: &str| real_path(&base.join(path), &roots);
    assert_eq!(real("p/sub/../sub"), Some(base.join("p/sub")));
    assert_eq!(real("free/x"), Some(base.join("other/x")));
    assert_eq!(
        real_path(&base.join("p/link/x"), &[]),
        Some(base.join("other/x"))
    );
    for path in ["p/link", "p/link/x", "to-link/x", "loop", "missing"] {
        assert_eq!(real(path), None, "{path}");
    }
    assert_eq!(real_path(Path::new("p"), &roots), None);
}

/// Beside the `bin` of a Go or a Java unpacked in the home, what they need is shown too. `~/go`
/// is a `GOPATH`, whatever lies there: its `src` holds projects.
#[cfg(unix)]
#[test]
fn an_installation_of_go_or_java_is_shown_with_what_it_needs() {
    // Outside the host's `/tmp`: a directory of `PATH` there is not shown at all.
    let exe = std::env::current_exe().unwrap();
    let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
    let home = fs::canonicalize(tmp.path()).unwrap();
    let files = [
        ".local/go/bin/go",
        ".local/go/VERSION",
        ".local/go/go.env",
        ".local/go/src/runtime.go",
        ".local/go/pkg/tool",
        ".local/go/notes.txt",
        "sdk/jdk/bin/java",
        "sdk/jdk/release",
        "sdk/jdk/conf/security",
        "sdk/jdk/jre/lib",
        "sdk/jdk/legal/license",
        // The mark of the other one.
        "sdk/other/bin/go",
        "sdk/other/release",
        "sdk/other/src/main.go",
        "go/bin/go",
        "go/VERSION",
        "go/src/project/main.go",
        // The same files directly in the home directory: it is never an installation.
        "bin/go",
        "bin/java",
        "VERSION",
        "release",
        "src/project/main.go",
        "pkg/mod/a.go",
        "conf/token",
    ];
    for file in files {
        let path = home.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "x").unwrap();
    }
    let policy = SandboxPolicy {
        home: Some(home.clone()),
        ..SandboxPolicy::default()
    };
    let bins = [
        ".local/go/bin",
        "sdk/jdk/bin",
        "sdk/other/bin",
        "go/bin",
        "bin",
    ];
    let bins: Vec<PathBuf> = bins.iter().map(|bin| home.join(bin)).collect();
    let view = resolve(&policy, &bins, None, None);
    let is_shown = |file: &str| inside(&home.join(file), &view.shown);
    for file in [
        ".local/go/VERSION",
        ".local/go/go.env",
        ".local/go/src/runtime.go",
        ".local/go/pkg/tool",
        "sdk/jdk/release",
        "sdk/jdk/conf/security",
        "sdk/jdk/jre/lib",
    ] {
        assert!(is_shown(file), "{file}: {:?}", view.shown);
    }
    for file in [
        ".local/go/notes.txt",
        "sdk/jdk/legal/license",
        "sdk/other/src/main.go",
        "go/src/project/main.go",
        "src/project/main.go",
        "pkg/mod/a.go",
        "conf/token",
        "VERSION",
    ] {
        assert!(!is_shown(file), "{file}: {:?}", view.shown);
    }
}

#[test]
fn secret_names_are_searched_up_to_a_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::create_dir_all(dir.join("a/b")).unwrap();
    for file in ["top.key", "a/b/.env", "a/b/run.sh"] {
        fs::write(dir.join(file), "x").unwrap();
    }
    let mut deep = secrets::in_dir(dir, true, 5).unwrap();
    deep.sort();
    assert_eq!(deep, [dir.join("a/b/.env"), dir.join("top.key")]);
    assert_eq!(secrets::in_dir(dir, true, 4), None);
    assert_eq!(
        secrets::in_dir(dir, false, 0),
        Some(vec![dir.join("top.key")])
    );
}
