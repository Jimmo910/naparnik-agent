use super::*;
use crate::onec::ProbeFs;
use std::fs;

#[test]
fn the_root_cache_is_available_during_a_probe() {
    let lock = SupportLock::default();
    let dir = Path::new("project");
    let mut dirs = BTreeSet::new();
    lock.include_roots(dir, &mut dirs, |path| {
        assert!(lock.probed_roots.try_lock().is_ok());
        Roots {
            dirs: BTreeSet::from([path.join("nested")]),
            complete: true,
        }
    });
    assert!(dirs.contains(&dir.join("nested")));
    dirs.clear();
    lock.include_roots(dir, &mut dirs, |_| unreachable!());
    assert!(dirs.contains(&dir.join("nested")));
}

#[test]
fn agents_share_the_union_of_their_discoveries() {
    let lock = SupportLock::default();
    let dir = Path::new("project");
    let mut dirs = BTreeSet::new();
    let found = |name: &str| Roots {
        dirs: BTreeSet::from([dir.join(name)]),
        complete: true,
    };
    lock.include_roots(dir, &mut dirs, |_| {
        lock.include_roots(dir, &mut BTreeSet::new(), |_| found("a"));
        found("b")
    });
    assert!(dirs.contains(&dir.join("a")));
    assert!(dirs.contains(&dir.join("b")));
    let mut cached = BTreeSet::new();
    lock.include_roots(dir, &mut cached, |_| unreachable!());
    assert_eq!(cached, dirs);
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
    lock.include_roots(dir, &mut dirs, |dir| {
        let mut fs = RealFs::new(dir);
        assert!(fs.read_dir(Path::new("two"), 10).is_err());
        probe_roots(dir, &mut fs)
    });
    assert!(dirs.contains(&dir.join("one")));
    add("two");
    dirs.clear();
    lock.include_roots(dir, &mut dirs, |dir| {
        probe_roots(dir, &mut RealFs::new(dir))
    });
    assert!(dirs.contains(&dir.join("one")));
    assert!(dirs.contains(&dir.join("two")));
}

#[test]
fn both_descriptor_names_accept_mixed_case() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (name, file) in [("cf", "configuration.XML"), ("edt", ".PROJECT")] {
        fs::create_dir(dir.join(name)).unwrap();
        fs::write(dir.join(name).join(file), "").unwrap();
    }
    let roots = probe_roots(dir, &mut RealFs::new(dir));
    assert!(roots.dirs.contains(&dir.join("cf")));
    assert!(roots.dirs.contains(&dir.join("edt/src")));
}
