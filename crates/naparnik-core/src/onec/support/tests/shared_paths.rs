//! Shared files of a dump below the project root.

use super::*;

const MODULE_PATH: &str = "cf/Catalogs/Товары/Ext/ObjectModule.bsl";

#[test]
fn one_map_for_the_dump_and_the_link_to_it() {
    let (tmp, root) = place();
    let cf = tmp.path().join("cf");
    dump(&cf, Some(&file(&[vendor(1, &[(1, CATALOG)])])));
    let alias = tmp.path().join("alias");
    naparnik_testkit::link_dir(&cf, &alias).unwrap();
    let files = [root.join(MODULE_PATH)];
    let direct = SupportLock::default();
    assert!(direct.check(&root, &files).locked.is_empty());
    let once = direct.memory().directory_reads;
    assert!(once > 0);

    let lock = SupportLock::default();
    let found = lock.check_in(&root, &files, &[alias], &[], &[]).unwrap();
    assert!(found.locked.is_empty());
    assert_eq!(lock.memory().directory_reads, once);
    assert!(lock.check(&root, &files).locked.is_empty());
    assert_eq!(lock.memory().directory_reads, once);
}

#[test]
fn a_failed_listing_checks_the_dump_before_reusing_its_map() {
    let (_tmp, root) = place();
    let cf = root.join("cf");
    dump(&cf, Some(&file(&[vendor(1, &[(1, CATALOG)])])));
    let inputs = BTreeSet::from([cf.join("Ext/ParentConfigurations.bin")]);
    let lock = SupportLock::default();
    let check = |file: &str, failed: &[PathBuf]| {
        lock.shared_objects(&inputs, &[root.join(file)], failed, Path::canonicalize)
    };
    check(MODULE_PATH, &[]).unwrap();
    let once = lock.memory().directory_reads;
    assert!(once > 0);
    let outside = [root.join("other/Forms")];
    assert_eq!(check(MODULE_PATH, &outside).unwrap_err(), outside[0]);
    let inside = [cf.join("Catalogs")];
    assert_eq!(check("note.md", &inside).unwrap_err(), inside[0]);
    assert_eq!(lock.memory().directory_reads, once);
    assert!(check("note.md", &outside).unwrap().is_empty());
    assert_eq!(lock.memory().directory_reads, 2 * once);
    check(MODULE_PATH, &[]).unwrap();
    assert_eq!(lock.memory().directory_reads, 2 * once);
}

#[test]
fn one_map_while_the_support_file_is_a_directory() {
    let (_tmp, root) = place();
    let cf = root.join("cf");
    dump(&cf, None);
    fs::create_dir_all(cf.join("Ext/ParentConfigurations.bin")).unwrap();
    let lock = SupportLock::default();
    let check = |name| locked(&lock, &root, name);
    assert_eq!(check(MODULE_PATH), ["cf/Catalogs/Товары"]);
    let once = lock.memory().directory_reads;
    assert!(once > 0);
    assert_eq!(check("cf/Catalogs/Товары.xml"), ["cf/Catalogs/Товары"]);
    assert_eq!(lock.memory().directory_reads, once);
    lock.refresh_after_patch();
    assert_eq!(check(MODULE_PATH), ["cf/Catalogs/Товары"]);
    assert_eq!(lock.memory().directory_reads, 2 * once);
}

#[test]
fn an_editable_object_on_a_volume_without_final_names() {
    check_editable_link(|_| Err(ErrorKind::Unsupported.into()));
}

#[test]
fn only_the_link_target_lacks_a_final_name() {
    check_editable_link(|path| {
        if path.ends_with("Товары") {
            return Err(ErrorKind::Other.into());
        }
        path.canonicalize()
    });
}

fn check_editable_link(canonical: impl Fn(&Path) -> std::io::Result<PathBuf>) {
    let (tmp, root) = place();
    let cf = tmp.path().join("cf");
    dump(&cf, Some(&file(&[vendor(1, &[(1, CATALOG)])])));
    let link = cf.join("Catalogs").join("Товары");
    let shared = tmp.path().join("shared");
    fs::rename(&link, &shared).unwrap();
    naparnik_testkit::link_dir(&shared, &link).unwrap();
    let lock = SupportLock::default();
    let source = root.join("shared/Ext/ObjectModule.bsl");
    let files = [source];
    let inputs = BTreeSet::from([root.join("cf/Ext/ParentConfigurations.bin")]);
    let found = lock
        .shared_objects(&inputs, &files, &[], canonical)
        .unwrap();
    assert!(found.contains(&root.join(MODULE_PATH)), "{found:?}");
    let once = lock.memory().directory_reads;
    assert!(once > 0);
    assert!(lock.check(&root, &files).locked.is_empty());
    assert_eq!(lock.memory().directory_reads, once);
}

#[test]
fn a_configuration_module_belongs_to_the_dump_at_its_real_path() {
    let (tmp, root) = place();
    let cf = tmp.path().join("cf");
    dump(&cf, Some(&file(&[vendor(0, &[])])));
    let shared = tmp.path().join("modules");
    let ext = cf.join("Ext");
    fs::rename(&ext, &shared).unwrap();
    naparnik_testkit::link_dir(&shared, &ext).unwrap();
    let lock = SupportLock::default();
    let file = "modules/ManagedApplicationModule.bsl";
    assert_eq!(locked(&lock, &root, file), ["cf/Configuration"]);
}

#[cfg(unix)]
#[test]
fn a_configuration_description_belongs_to_the_dump_at_its_real_path() {
    let (_tmp, root) = place();
    let cf = root.join("cf");
    dump(&cf, Some(&file(&[vendor(0, &[])])));
    let real = root.join("description.xml");
    let link = cf.join("Configuration.xml");
    fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink(&real, link).unwrap();
    let lock = SupportLock::default();
    assert_eq!(
        locked(&lock, &root, "description.xml"),
        ["cf/Configuration"]
    );
}

#[cfg(unix)]
#[test]
fn a_link_resolution_error_names_the_collection() {
    use std::os::unix::fs::PermissionsExt;

    let (_tmp, root) = place();
    let cf = root.join("cf");
    dump(&cf, Some(&file(&[vendor(1, &[])])));
    let link = cf.join("Catalogs/Stock.xml");
    let dir = root.join("shared");
    put(&dir, "Stock.xml", &describing("Catalog", 10));
    std::os::unix::fs::symlink(dir.join("Stock.xml"), &link).unwrap();
    let lock = SupportLock::default();
    let inputs = BTreeSet::from([cf.join("Ext/ParentConfigurations.bin")]);
    let files = [root.join(MODULE_PATH)];
    fs::set_permissions(&dir, PermissionsExt::from_mode(0o000)).unwrap();
    let restricted = link.metadata().is_err();
    let result = lock.shared_objects(&inputs, &files, &[], Path::canonicalize);
    fs::set_permissions(&dir, PermissionsExt::from_mode(0o700)).unwrap();
    if restricted {
        assert_eq!(result.unwrap_err(), cf.join("Catalogs"));
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_future_description_has_a_name_in_the_dump() {
    let (_tmp, root) = place();
    let cf = root.join("cf");
    dump(&cf, Some(&file(&[vendor(1, &[])])));
    let link = cf.join("Catalogs/Stock.xml");
    std::os::unix::fs::symlink("../../future.xml", &link).unwrap();
    let lock = SupportLock::default();
    let inputs = BTreeSet::from([cf.join("Ext/ParentConfigurations.bin")]);
    let files = [root.join("future.xml")];
    let found = lock
        .shared_objects(&inputs, &files, &[], Path::canonicalize)
        .unwrap();
    assert!(found.contains(&link));
}
