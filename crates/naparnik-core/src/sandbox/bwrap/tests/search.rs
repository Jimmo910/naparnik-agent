//! The search for sockets in the write roots: a root inside a mask, a big root beside a small one,
//! a socket that goes before the start.

use std::cell::Cell;
use std::fs;
use std::os::unix::net::UnixListener;

use super::*;

/// A short directory (a socket's path has little room) with `dirs` in it.
fn tree(dirs: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::Builder::new().prefix("s").tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    for dir in dirs {
        fs::create_dir_all(base.join(dir)).unwrap();
    }
    (tmp, base)
}

fn found(base: &Path, roots: &[&str], masked: &[PathBuf]) -> Vec<PathBuf> {
    let project = base.join("p");
    let mut write_roots = vec![project.clone()];
    write_roots.extend(roots.iter().map(|root| base.join(root)));
    let policy = SandboxPolicy {
        project_root: project,
        write_roots,
        ..SandboxPolicy::default()
    };
    masks::in_write_roots(&policy, &ProjectScan::default(), masked)
}

/// `TMPDIR=/run/user/<uid>/tmp`: the mask of `/run/user` is placed around that root, so its sockets
/// need masks of their own; a mask inside the root still closes its directory.
#[test]
fn a_root_inside_a_mask_is_searched() {
    let (_tmp, base) = tree(&["p", "ru/1/tmp/a", "ru/1/tmp/masked"]);
    let tmpdir = base.join("ru/1/tmp");
    let socket = tmpdir.join("a/s");
    let _listeners =
        [&socket, &tmpdir.join("masked/s")].map(|path| UnixListener::bind(path).unwrap());
    let masked = [base.join("ru"), tmpdir.join("masked")];
    assert_eq!(
        found(&base, &["ru/1/tmp"], &masked),
        std::slice::from_ref(&socket)
    );
    // The root is the mask itself.
    let masked = [tmpdir.clone(), tmpdir.join("masked")];
    assert_eq!(found(&base, &["ru/1/tmp"], &masked), [socket]);
}

/// A big `writable` directory does not use up the entries of the other roots.
#[test]
fn a_big_root_leaves_the_others_their_search() {
    let (_tmp, base) = tree(&["p", "big", "t"]);
    for file in 0..5_001 {
        fs::write(base.join("big").join(file.to_string()), "").unwrap();
    }
    let socket = base.join("t/s");
    let _listener = UnixListener::bind(&socket).unwrap();
    for roots in [["big", "t"], ["t", "big"]] {
        assert_eq!(found(&base, &roots, &[]), std::slice::from_ref(&socket));
    }
}

/// A socket that goes with its directory (mkdtemp) between the search and the start: the mounts
/// are resolved once more, without the bind of a directory that is not there.
#[test]
fn a_vanished_directory_is_not_mounted() {
    let (_tmp, base) = tree(&["p", "t/made", "away"]);
    let made = base.join("t/made");
    let _listener = UnixListener::bind(made.join("s")).unwrap();
    let policy = SandboxPolicy {
        project_root: base.join("p"),
        write_roots: vec![base.join("p"), base.join("t")],
        ..SandboxPolicy::default()
    };
    let calls = Cell::new(0);
    let resolve = |vanish: bool| {
        calls.set(calls.get() + 1);
        let scan = ProjectScan::default();
        let sockets = masks::in_write_roots(&policy, &scan, &[]);
        let mounts = mounts_for_scan(&policy, &scan, &sockets, None);
        if vanish && calls.get() == 1 {
            assert!(mounts.guards.contains(&made), "{mounts:?}");
            fs::rename(&made, base.join("away/made")).unwrap();
        }
        mounts
    };
    let mounts = settled(|| Ok(resolve(true))).unwrap();
    assert_eq!(calls.get(), 2);
    assert!(mounts.all_there(), "{mounts:?}");
    assert!(mounts.guards.is_empty() && mounts.hidden_files.is_empty());

    calls.set(0);
    let _again = settled(|| Ok(resolve(false))).unwrap();
    assert_eq!(calls.get(), 1);
}

/// A directory added to the project is walked by the scan like the project, not once more here.
#[test]
fn a_socket_in_an_added_directory_is_found_once() {
    let (_tmp, base) = tree(&["p", "lib"]);
    let socket = base.join("lib/s");
    let _listener = UnixListener::bind(&socket).unwrap();
    let mut policy = SandboxPolicy {
        project_root: base.join("p"),
        write_roots: vec![base.join("p")],
        ..SandboxPolicy::default()
    };
    policy.add_root(&base.join("lib"), None);
    let scan = ProjectScan::walk(&policy, ScanLimits::default()).unwrap();
    assert_eq!(masks::in_write_roots(&policy, &scan, &[]), [socket]);
}

#[test]
fn an_added_directory_in_a_read_only_home_tool_is_scanned() {
    let (_tmp, base) = tree(&["copy", "data", "home/.cache/lib"]);
    let lib = base.join("home/.cache/lib");
    let secret = lib.join(".env");
    fs::write(&secret, "x").unwrap();
    let mut policy = SandboxPolicy {
        project_root: base.join("copy"),
        home: Some(base.join("home")),
        data_dir: base.join("data"),
        write_roots: vec![base.join("copy")],
        ..SandboxPolicy::default()
    };
    policy.restrict_added(&lib);
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")));
    let args = backend.wrap(&policy, &strings(&["true"])).unwrap();
    let path = secret.to_str().unwrap();
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", "/dev/null", path])
    );
}

#[test]
fn the_program_selects_the_visible_part_of_an_added_directory() {
    let exe = std::env::current_exe().unwrap();
    let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let added = base.join("tools");
    let bin = added.join("bin");
    let secret = bin.join("deep/.env");
    fs::create_dir_all(bin.join("deep")).unwrap();
    fs::write(&secret, "x").unwrap();
    fs::write(bin.join("tool"), "").unwrap();
    fs::write(added.join(".env"), "x").unwrap();
    let (_tmp, project) = tree(&["data", "copy"]);
    let mut policy = SandboxPolicy {
        project_root: project.join("copy"),
        data_dir: project.join("data"),
        write_roots: vec![project.join("copy")],
        ..SandboxPolicy::default()
    };
    policy.restrict_added(&added);
    let backend = BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap")));
    let other = backend.wrap(&policy, &strings(&["true"])).unwrap();
    assert!(!other.iter().any(|arg| Path::new(arg).starts_with(&added)));
    let args = backend
        .wrap(&policy, &[bin.join("tool").display().to_string()])
        .unwrap();
    let hidden = secret.to_str().unwrap();
    assert!(
        args.windows(3)
            .any(|w| w == ["--ro-bind", "/dev/null", hidden])
    );
    assert!(!args.iter().any(|arg| Path::new(arg) == added));
}

#[test]
fn an_agent_scans_sockets_in_the_added_part_once() {
    let (_tmp, base) = tree(&["p", "t/lib"]);
    let socket = base.join("t/lib/s");
    let _listener = UnixListener::bind(&socket).unwrap();
    let mut policy = SandboxPolicy {
        project_root: base.join("p"),
        write_roots: vec![base.join("p"), base.join("t")],
        temp_dir: base.join("t"),
        ..SandboxPolicy::default()
    };
    policy.restrict_added(&base.join("t/lib"));
    let scan = ProjectScan::walk(&policy, ScanLimits::default()).unwrap();
    assert_eq!(scan.sockets, std::slice::from_ref(&socket));
    assert_eq!(masks::in_write_roots(&policy, &scan, &[]), [socket]);
}
