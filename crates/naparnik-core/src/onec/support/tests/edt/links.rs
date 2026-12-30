//! Edits through the real names of files shared with an EDT project.

use super::*;

#[test]
fn a_configuration_directory_has_a_rule_at_its_real_path() {
    let (tmp, root) = place();
    project(&root, Some(&support(DISTRIBUTIVE, &[&[]])));
    let dir = tmp.path().join("src").join("Configuration");
    let shared = tmp.path().join("shared");
    fs::rename(&dir, &shared).unwrap();
    naparnik_testkit::link_dir(&shared, &dir).unwrap();
    for file in [
        "shared/ManagedApplicationModule.bsl",
        "shared/Configuration.mdo",
    ] {
        let lock = SupportLock::default();
        assert_eq!(locked(&lock, &root, file), ["src/Configuration"]);
    }
}

#[test]
fn an_xdto_package_has_a_rule_on_the_first_edit_by_real_path() {
    const PACKAGE: u32 = 8;
    let (tmp, root) = place();
    let rules = [(CONFIGURATION, ALLOWED), (PACKAGE, USED)];
    project(&root, Some(&support("", &[&rules])));
    let packages = tmp.path().join("src").join("XDTOPackages");
    fs::create_dir_all(&packages).unwrap();
    let shared = tmp.path().join("shared");
    put(&shared, "Exchange.mdo", &mdo("XDTOPackage", PACKAGE, &[]));
    put(&shared, "Package.xdto", "<package/>");
    naparnik_testkit::link_dir(&shared, &packages.join("Exchange")).unwrap();
    let lock = SupportLock::default();
    assert_eq!(
        locked(&lock, &root, "shared/Package.xdto"),
        ["src/XDTOPackages/Exchange"]
    );
}

#[cfg(unix)]
#[test]
fn a_linked_configuration_description_has_a_rule_at_its_real_path() {
    let (_tmp, root) = place();
    project(&root, Some(&support(DISTRIBUTIVE, &[&[]])));
    let link = root.join("src/Configuration/Configuration.mdo");
    let real = root.join("description.mdo");
    fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink(&real, link).unwrap();
    let lock = SupportLock::default();
    assert_eq!(
        locked(&lock, &root, "description.mdo"),
        ["src/Configuration"]
    );
}
