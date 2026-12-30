//! The first edit in a project with a separate configuration dump.

use super::*;

fn nested() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    dump_at(&root.join("cf"));
    (tmp, root)
}

#[tokio::test]
async fn a_first_edit_by_real_path_names_the_catalog() {
    for (object, module) in [
        (true, "shared/Ext/Module.bsl"),
        (false, "shared/Module.bsl"),
    ] {
        let (tmp, root) = nested();
        let mut link = tmp.path().join("cf").join("Catalogs").join("Товары");
        if !object {
            link.push("Ext");
        }
        let shared = tmp.path().join("shared");
        fs::rename(&link, &shared).unwrap();
        naparnik_testkit::link_dir(&shared, &link).unwrap();
        assert_support_question(&root, module, "cf/Catalogs/Товары").await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_first_edit_of_the_description_uses_its_name_in_the_dump() {
    let (_tmp, root) = nested();
    let link = root.join("cf/Catalogs/Товары.xml");
    let real = root.join("catalog.XML");
    fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink(&real, link).unwrap();
    let before = fs::read(&real).unwrap();
    let setup = Setup::new(PermissionMode::FullAuto);
    let deny = Decision::Deny { comment: None };
    let (questions, results) = write(&root, &setup, &["catalog.XML"], &deny).await;
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert!(
        questions[0].0.contains("cf/Catalogs/Товары"),
        "{questions:?}"
    );
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
    assert_eq!(fs::read(real).unwrap(), before);
}

#[cfg(unix)]
fn shared_forms(root: &Path, link_catalog: bool) {
    use std::os::unix::fs::symlink;

    let catalog = root.join("cf/Catalogs/Склады");
    let shared = root.join("shared");
    let forms = shared.join("Forms");
    if link_catalog {
        fs::rename(&catalog, &shared).unwrap();
        symlink(&shared, &catalog).unwrap();
    } else {
        symlink(&forms, catalog.join("Forms")).unwrap();
    }
    fs::create_dir_all(&forms).unwrap();
    let object = root.join("object");
    fs::create_dir_all(object.join("Ext/Form")).unwrap();
    let first = "00000000-0000-4000-8000-000000000004";
    let second = "00000000-0000-4000-8000-000000000005";
    for (name, id) in [("F1", first), ("F2", second)] {
        let text = format!(
            "<MetaDataObject><Form uuid=\"{id}\"><Properties><Name>{name}</Name></Properties>\
             </Form></MetaDataObject>"
        );
        fs::write(forms.join(format!("{name}.xml")), text).unwrap();
        symlink(&object, forms.join(name)).unwrap();
    }
    let rules = [(1, CONFIGURATION), (1, EDITABLE), (1, first), (0, second)];
    fs::write(root.join("cf").join(SUPPORT_FILE), support(&[&rules])).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn the_real_forms_directory_must_be_readable_for_both_links() {
    use std::os::unix::fs::PermissionsExt;

    for (link_catalog, name) in [
        (false, "Module.bsl"),
        (true, "Module.bsl"),
        (true, "note.md"),
    ] {
        let (_tmp, root) = nested();
        shared_forms(&root, link_catalog);
        let forms = root.join("shared/Forms");
        fs::set_permissions(&forms, PermissionsExt::from_mode(0o311)).unwrap();
        let restricted = forms.read_dir().is_err();
        let path = format!("shared/Forms/F1/Ext/Form/{name}");
        let (_, results) = write(&root, &exec(), &[&path], &Decision::Allow).await;
        fs::set_permissions(&forms, PermissionsExt::from_mode(0o700)).unwrap();
        if restricted {
            assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
            assert!(results[0].1.contains("shared/Forms"), "{results:?}");
            assert!(!root.join("object/Ext/Form").join(name).exists());
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_editable_catalog_can_be_written_beside_a_dangling_link() {
    let (_tmp, root) = nested();
    std::os::unix::fs::symlink("missing", root.join("cf/Catalogs/Товары/draft")).unwrap();
    let path = "cf/Catalogs/Склады/Ext/Module.bsl";
    let (_, results) = write(&root, &exec(), &[path], &Decision::Allow).await;
    assert_eq!(results[0].0, ToolStatus::Ok, "{results:?}");
    assert!(root.join(path).is_file());
}
