use super::*;
use crate::onec::ProbeFs;
use std::fs;

#[test]
fn the_root_cache_is_available_during_a_probe() {
    let lock = SupportLock::default();
    let dir = Path::new("project");
    let mut dirs = BTreeSet::new();
    lock.include_roots(dir, &mut dirs, |path, _| {
        assert!(lock.probed_roots.try_lock().is_ok());
        Roots {
            dirs: BTreeSet::from([path.join("nested")]),
            ..Roots::default()
        }
    });
    assert!(dirs.contains(&dir.join("nested")));
    dirs.clear();
    lock.include_roots(dir, &mut dirs, |_, _| unreachable!());
    assert!(dirs.contains(&dir.join("nested")));
}

#[test]
fn agents_share_the_union_of_their_discoveries() {
    let lock = SupportLock::default();
    let dir = Path::new("project");
    let mut dirs = BTreeSet::new();
    let found = |name: &str| Roots {
        dirs: BTreeSet::from([dir.join(name)]),
        ..Roots::default()
    };
    lock.include_roots(dir, &mut dirs, |_, _| {
        lock.include_roots(dir, &mut BTreeSet::new(), |_, _| found("a"));
        found("b")
    });
    assert!(dirs.contains(&dir.join("a")));
    assert!(dirs.contains(&dir.join("b")));
    let mut cached = BTreeSet::new();
    lock.include_roots(dir, &mut cached, |_, _| unreachable!());
    assert_eq!(cached, dirs);
}

#[test]
fn agents_keep_the_pending_branches_of_both_probes() {
    let lock = SupportLock::default();
    let dir = Path::new("project");
    let partial = |branch: &str| Roots {
        retry: BTreeSet::from([PathBuf::from(branch)]),
        ..Roots::default()
    };
    let mut dirs = BTreeSet::new();
    lock.include_roots(dir, &mut dirs, |_, _| {
        lock.include_roots(dir, &mut BTreeSet::new(), |_, _| partial("one"));
        partial("two")
    });
    lock.include_roots(dir, &mut dirs, |_, retry| {
        assert_eq!(retry, BTreeSet::from(["one".into(), "two".into()]));
        Roots::default()
    });
    lock.include_roots(dir, &mut dirs, |_, _| unreachable!());
}

#[test]
fn the_next_check_completes_a_partial_listing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let add = |name: &str| {
        fs::create_dir(dir.join(name)).unwrap();
        fs::write(dir.join(name).join(CONFIGURATION_XML), "").unwrap();
    };
    add("one");
    let lock = SupportLock::default();
    let mut dirs = BTreeSet::new();
    lock.include_roots(dir, &mut dirs, |dir, retry| {
        let mut fs = RealFs::new(dir);
        assert!(fs.read_dir(Path::new("two"), 10).is_err());
        probe_roots(dir, &mut fs, retry)
    });
    assert!(dirs.contains(&dir.join("one")));
    let retry = |dir: &Path, retry: BTreeSet<PathBuf>| {
        assert_eq!(retry, BTreeSet::from([PathBuf::from("two")]));
        let found = probe_roots(dir, &mut RealFs::new(dir), retry);
        assert!(!found.dirs.contains(&dir.join("one")));
        found
    };
    dirs.clear();
    lock.include_roots(dir, &mut dirs, retry);
    assert!(dirs.contains(&dir.join("one")));
    add("two");
    dirs.clear();
    lock.include_roots(dir, &mut dirs, retry);
    assert!(dirs.contains(&dir.join("one")));
    assert!(dirs.contains(&dir.join("two")));
    lock.include_roots(dir, &mut dirs, |_, _| unreachable!());
}

#[cfg(unix)]
#[test]
fn a_retried_listing_stays_in_the_original_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("project");
    fs::create_dir(&dir).unwrap();
    fs::write(tmp.path().join(CONFIGURATION_XML), "").unwrap();
    std::os::unix::fs::symlink("..", dir.join("part")).unwrap();
    let retry = BTreeSet::from([PathBuf::from("part")]);
    let roots = probe_roots(&dir, &mut RealFs::new(&dir), retry);
    assert!(roots.dirs.is_empty());
}

#[test]
fn both_descriptor_names_accept_mixed_case() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, file) in [("cf", "configuration.XML"), ("edt", ".PROJECT")] {
        fs::create_dir(dir.join(name)).unwrap();
        fs::write(dir.join(name).join(file), "").unwrap();
    }
    let roots = probe_roots(dir, &mut RealFs::new(dir), BTreeSet::new());
    assert!(roots.dirs.contains(&dir.join("cf")));
    assert!(roots.dirs.contains(&dir.join("edt/src")));
}
