//! What the names say: an object that has lost its description is no new one, and a name in another
//! spelling is the same file.

use super::*;

const CATALOG_XML: &str = "Catalogs/Товары.xml";
const CATALOG_MODULE: &str = "Catalogs/Товары/Ext/ObjectModule.bsl";
const FORM_XML: &str = "Catalogs/Товары/Forms/Форма.xml";
const NEW_XML: &str = "Catalogs/Новый.xml";

/// The dump with an editable configuration, which names none of its objects.
fn place_with(rules: &[(u32, u32)]) -> (tempfile::TempDir, PathBuf) {
    let (tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, rules)])));
    put(&root, CATALOG_MODULE, "");
    (tmp, root)
}

fn lose(root: &Path, path: &str) {
    fs::rename(root.join(path), root.join("old.xml")).unwrap();
}

fn is_free(root: &Path, path: &str) -> bool {
    locked(&SupportLock::default(), root, path).is_empty()
}

#[test]
fn an_object_with_files_and_no_description_is_not_new() {
    let unknown = ObjectSupport::Undescribed;
    let (_tmp, root) = place_with(&[(0, CATALOG)]);
    lose(&root, CATALOG_XML);
    for path in [CATALOG_XML, CATALOG_MODULE] {
        assert_asked(&root, path, "Catalogs/Товары", unknown);
    }
    // Nor does a patch bring it as a new one.
    let files = [CATALOG_MODULE, CATALOG_XML].map(|path| root.join(path));
    let checked = SupportLock::default().check(&root, &files);
    assert_eq!(checked.locked.len(), 1);

    // Without files, or with an empty directory, it is one.
    assert!(is_free(&root, NEW_XML));
    fs::create_dir(root.join("Catalogs/Новый")).unwrap();
    assert!(is_free(&root, NEW_XML));
    put(&root, "Catalogs/Новый/Ext/ObjectModule.bsl", "");
    assert_asked(&root, NEW_XML, "Catalogs/Новый", unknown);
}

#[test]
fn a_description_damaged_at_its_start_is_not_a_missing_one() {
    let (_tmp, root) = place_with(&[(0, CATALOG)]);
    for damaged in ["", "<MetaDa", "<<<<<<< HEAD\n<MetaDataObject>"] {
        put(&root, NEW_XML, damaged);
        let unknown = ObjectSupport::Undescribed;
        assert_asked(&root, NEW_XML, "Catalogs/Новый", unknown);
    }
}

#[test]
fn a_form_with_files_and_no_description_is_not_new() {
    let (_tmp, root) = place_with(&[(1, CATALOG), (0, FORM)]);
    lose(&root, FORM_XML);
    let form = "Catalogs/Товары/Forms/Форма";
    for path in [FORM_XML, "Catalogs/Товары/Forms/Форма/Ext/Form.xml"] {
        assert_asked(&root, path, form, ObjectSupport::Undescribed);
    }
    for new in [
        "Catalogs/Товары/Forms/Новая.xml",
        "Catalogs/Товары/Forms/Новая/Ext/Form/Module.bsl",
    ] {
        assert!(is_free(&root, new), "{new}");
    }
    // Other directories of the object hold no objects.
    let other = "Catalogs/Товары/Files/images/a/Form.xml";
    put(&root, other, "");
    assert!(is_free(&root, other));
}

/// Such a name opens the file on a file system that ignores more than the case of Latin letters.
#[test]
fn another_spelling_of_a_support_file_is_the_support_file() {
    let (_tmp, root) = place();
    for (path, name) in [
        (
            "src/Configuration/Configuration.di\u{17f}tr",
            "src/Configuration/Configuration.distr",
        ),
        (
            "src/Configuration/Configuration.di\u{fb06}r",
            "src/Configuration/Configuration.distr",
        ),
        (
            "src/Con\u{fb01}guration/Con\u{fb01}guration.distr",
            "src/Configuration/Configuration.distr",
        ),
        (
            "src/Configuration/ParentCon\u{fb01}gurations.bin",
            "src/Configuration/ParentConfigurations.bin",
        ),
        (
            "E\u{200c}xt/ParentConfigurations.bin",
            "Ext/ParentConfigurations.bin",
        ),
    ] {
        assert_asked(&root, path, name, ObjectSupport::SupportFile);
    }
}

/// The configuration still names the object.
#[test]
fn another_spelling_of_a_lost_object_is_that_object() {
    let (_tmp, root) = place_with(&[(0, CATALOG)]);
    let id = uuid(CONFIGURATION);
    let text = format!(
        "<MetaDataObject><Configuration uuid=\"{id}\"><ChildObjects><Task>Mass</Task>\
         </ChildObjects></Configuration></MetaDataObject>"
    );
    put(&root, "Configuration.xml", &text);
    for name in ["Tasks/Mass", "Tasks/Ma\u{df}", "Ta\u{17f}ks/mass"] {
        let path = format!("{name}.xml");
        assert_asked(&root, &path, name, ObjectSupport::Undescribed);
    }
    assert!(is_free(&root, "Tasks/Mast.xml"));
}

#[test]
fn the_shared_form_directory_uses_the_form_rule() {
    let (tmp, root) = place_with(&[(1, CATALOG), (0, FORM)]);
    let lock = SupportLock::default();
    let form = "Catalogs/Товары/Forms/Форма";
    let module = "shared/Ext/Form/Module.bsl";
    let shared = tmp.path().join("shared");
    let mut link = tmp.path().to_owned();
    link.extend(form.split('/'));
    fs::rename(&link, &shared).unwrap();
    assert!(locked(&lock, &root, module).is_empty());
    naparnik_testkit::link_dir(&shared, &link).unwrap();
    lock.refresh_after_patch();
    assert_eq!(locked(&lock, &root, module), [form]);
}

#[test]
fn only_edits_in_the_dump_build_its_directory_map() {
    let (_tmp, root) = place();
    let nested = root.join("dump");
    dump(&nested, Some(&file(&[vendor(1, &[(0, CATALOG)])])));
    let lock = SupportLock::default();
    let reads = || lock.memory().directory_reads;
    let dirs = [nested.clone()];
    let check = |path: &str| {
        lock.check_in(&root, &[root.join(path)], &dirs, &[], &[])
            .unwrap()
            .locked
    };
    assert!(check("README.md").is_empty());
    assert_eq!(reads(), 0);
    let first = "dump/Catalogs/Товары/Ext/Module.bsl";
    let second = "dump/Catalogs/Товары.xml";
    assert_eq!(check(first).len(), 1);
    let once = reads();
    assert!(once > 0);
    lock.written(&[root.join(first)]);
    assert_eq!(check(second).len(), 1);
    assert_eq!(reads(), once);
    let failed = [nested.join("Catalogs")];
    let paths = [root.join(first)];
    let error = lock
        .check_in(&root, &paths, &dirs, &[], &failed)
        .unwrap_err();
    assert_eq!(error, failed[0]);
    assert_eq!(reads(), once);
    lock.written(&[nested.join("Ext/ParentConfigurations.bin")]);
    assert_eq!(check(first).len(), 1);
    assert_eq!(reads(), 2 * once);
    lock.refresh_after_patch();
    assert_eq!(check(second).len(), 1);
    assert_eq!(reads(), 3 * once);
}

#[test]
fn the_directory_limit_reports_where_the_search_stopped() {
    let (_tmp, root) = place_with(&[(1, CATALOG)]);
    let lock = SupportLock::default();
    assert_eq!(lock.directory_limit(), 300_000);
    lock.memory().directory_limit = Some(1);
    let files = [root.join(CATALOG_MODULE)];
    let err = lock.check_in(&root, &files, &[], &[], &[]).unwrap_err();
    assert_eq!(err.parent(), Some(root.as_path()));
    let (model, user) = text::ownership_unknown(&err, &root);
    for message in [model, user] {
        assert!(message.contains("[onec]"), "{message}");
        assert!(message.contains("support = \"off\""), "{message}");
        assert!(message.contains("config.toml"), "{message}");
    }
    assert_eq!(lock.memory().directory_reads, 1);
    lock.memory().directory_limit = None;
    assert!(lock.check_in(&root, &files, &[], &[], &[]).is_ok());
    assert!(lock.memory().directory_reads > 1);
}

#[cfg(unix)]
#[test]
fn an_incomplete_map_names_the_directory_and_can_be_retried() {
    use std::os::unix::fs::PermissionsExt;

    let (_tmp, root) = place_with(&[(1, CATALOG)]);
    let dir = root.join("Catalogs/Товары/Forms");
    let lock = SupportLock::default();
    let files = [root.join(CATALOG_MODULE)];
    fs::set_permissions(&dir, PermissionsExt::from_mode(0o311)).unwrap();
    let restricted = dir.read_dir().is_err();
    let result = lock.check_in(&root, &files, &[], &[], &[]);
    fs::set_permissions(&dir, PermissionsExt::from_mode(0o700)).unwrap();
    if restricted {
        assert_eq!(result.unwrap_err(), dir);
    }
    assert!(lock.check_in(&root, &files, &[], &[], &[]).is_ok());
}

#[test]
fn a_cycle_lists_each_real_directory_once() {
    let (tmp, root) = place();
    put(
        &root,
        "Ext/ParentConfigurations.bin",
        &file(&[vendor(1, &[])]),
    );
    let subsystems = tmp.path().join("Subsystems");
    for name in ["Sales", "Stock"] {
        let object = subsystems.join(name);
        fs::create_dir_all(&object).unwrap();
        naparnik_testkit::link_dir(&subsystems, &object.join("Subsystems")).unwrap();
    }
    let lock = SupportLock::default();
    let files = [root.join("Subsystems/Sales/Ext/Module.bsl")];
    assert!(lock.check_in(&root, &files, &[], &[], &[]).is_ok());
    assert_eq!(lock.memory().directory_reads, 4);
}

#[test]
fn cache_invalidation_recognizes_the_input_by_name() {
    let root = Path::new("project/alias/../dump");
    let path = root.join("eXt/parentCONFIGURATIONS.bin");
    assert_eq!(input_parts(&path), Some((root, "Ext", SUPPORT_FILE)));
    let path = root.join("configuration/Configuration.distr");
    assert_eq!(
        input_parts(&path),
        Some((root, "Configuration", "Configuration.distr"))
    );
    assert_eq!(input_parts(&root.join("other/Configuration.distr")), None);
}

/// A support file written over within the time and the size it had is read again.
#[test]
fn a_support_file_that_was_written_is_read_again() {
    let (_tmp, root) = place_with(&[(1, CATALOG)]);
    let support = root.join("Ext/ParentConfigurations.bin");
    let lock = SupportLock::default();
    assert!(locked(&lock, &root, CATALOG_MODULE).is_empty());
    let time = fs::metadata(&support).unwrap().modified().unwrap();
    fs::write(&support, file(&[vendor(1, &[(0, CATALOG)])])).unwrap();
    let opened = fs::File::options().write(true).open(&support).unwrap();
    opened.set_modified(time).unwrap();
    drop(opened);
    lock.written(&[root.join(CATALOG_MODULE)]);
    assert!(locked(&lock, &root, CATALOG_MODULE).is_empty());
    lock.written(&[support]);
    assert_eq!(locked(&lock, &root, CATALOG_MODULE), ["Catalogs/Товары"]);
}

#[cfg(unix)]
#[test]
fn support_paths_stay_known_when_the_rules_are_read_again() {
    let (_tmp, root) = place();
    let nested = root.join("nested");
    dump(&nested, Some(&file(&[vendor(1, &[(0, CATALOG)])])));
    fs::rename(nested.join("Ext"), root.join("shared")).unwrap();
    std::os::unix::fs::symlink("../shared", nested.join("Ext")).unwrap();
    let lock = SupportLock::default();
    assert_eq!(
        locked(&lock, &root, "nested/Catalogs/Товары.xml"),
        ["nested/Catalogs/Товары"]
    );
    lock.written(&[nested.join("Ext/ParentConfigurations.bin")]);
    assert_eq!(
        locked(&lock, &root, "shared/ParentConfigurations.bin"),
        ["nested/Ext/ParentConfigurations.bin"]
    );
}

#[test]
fn an_added_directory_is_probed_when_it_becomes_available() {
    let (tmp, root) = place();
    let added = root.join("added");
    let shared = root.join("shared");
    let targets = [shared.join("ParentConfigurations.bin")];
    let lock = SupportLock::default();
    let check = || {
        lock.check_in(&root, &targets, &[], std::slice::from_ref(&added), &[])
            .unwrap()
    };
    assert!(check().locked.is_empty());
    let nested = added.join("nested");
    dump(&nested, Some(&file(&[vendor(1, &[(0, CATALOG)])])));
    fs::rename(nested.join("Ext"), &shared).unwrap();
    let link = tmp.path().join("added").join("nested").join("Ext");
    naparnik_testkit::link_dir(&tmp.path().join("shared"), &link).unwrap();
    let found = check().locked;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].name, "added/nested/Ext/ParentConfigurations.bin");
}

#[test]
fn a_nested_edt_project_names_its_shared_configuration_directory() {
    let (tmp, root) = place();
    let (other, shared) = place();
    let nested = tmp.path().join("nested");
    put(
        &nested,
        ".project",
        "<projectDescription><natures><nature>com._1c.g5.v8.dt.core.V8ConfigurationNature</nature></natures></projectDescription>",
    );
    fs::create_dir(nested.join("src")).unwrap();
    put(&shared, "Configuration.mdo", "<Configuration/>");
    naparnik_testkit::link_dir(other.path(), &nested.join("src").join("Configuration")).unwrap();
    let target = shared.join("Configuration.distr");
    let found = SupportLock::default().check(&root, &[target]).locked;
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].name,
        "nested/src/Configuration/Configuration.distr"
    );
}

#[cfg(unix)]
#[test]
fn a_chain_of_file_names_identifies_the_new_support_source() {
    let (_tmp, root) = place();
    let ext = root.join("Ext");
    fs::create_dir(&ext).unwrap();
    std::os::unix::fs::symlink("../file0", ext.join("ParentConfigurations.bin")).unwrap();
    for n in 0..41 {
        std::os::unix::fs::symlink(format!("file{}", n + 1), root.join(format!("file{n}")))
            .unwrap();
    }
    assert_eq!(
        locked(&SupportLock::default(), &root, "file41"),
        ["Ext/ParentConfigurations.bin"]
    );
}

#[cfg(unix)]
#[test]
fn support_uses_the_current_contents_of_its_source() {
    let (_tmp, root) = place_with(&[(1, CATALOG)]);
    let path = root.join("Ext/ParentConfigurations.bin");
    let source = root.join("state.bin");
    fs::rename(&path, &source).unwrap();
    std::os::unix::fs::symlink("../state.bin", path).unwrap();
    let lock = SupportLock::default();
    assert!(locked(&lock, &root, CATALOG_MODULE).is_empty());
    let before = fs::metadata(&source).unwrap();
    fs::write(&source, file(&[vendor(1, &[(0, CATALOG)])])).unwrap();
    let opened = fs::File::options().write(true).open(&source).unwrap();
    opened.set_modified(before.modified().unwrap()).unwrap();
    drop(opened);
    lock.written(&[source]);
    assert_eq!(locked(&lock, &root, CATALOG_MODULE), ["Catalogs/Товары"]);
}
