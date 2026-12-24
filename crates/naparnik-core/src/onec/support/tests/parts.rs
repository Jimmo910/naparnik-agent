//! What is described in the file of an object of a Configurator dump: commands, attributes,
//! tabular sections.

use super::*;

const COMMAND: u32 = 10;
const ATTRIBUTE: u32 = 11;
const SECTION: u32 = 12;
const COLUMN: u32 = 13;

const CATALOG_XML: &str = "Catalogs/Товары.xml";
const COMMAND_DIR: &str = "Catalogs/Товары/Commands/Печать";
const COMMAND_MODULE: &str = "Catalogs/Товары/Commands/Печать/Ext/CommandModule.bsl";
const OBJECT_MODULE: &str = "Catalogs/Товары/Ext/ObjectModule.bsl";

fn part(class: &str, n: u32, name: &str, children: &str) -> String {
    let id = uuid(n);
    format!(
        "<{class} uuid=\"{id}\"><Properties><Name>{name}</Name></Properties>\
         <ChildObjects>{children}</ChildObjects></{class}>"
    )
}

/// The dump whose catalog has an attribute with the name of its command, a tabular section with a
/// column and the command.
fn with_parts(rules: &[(u32, u32)]) -> (tempfile::TempDir, PathBuf) {
    let (tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, rules)])));
    let children = [
        part("Attribute", ATTRIBUTE, "Печать", ""),
        part(
            "TabularSection",
            SECTION,
            "Цены",
            &part("Attribute", COLUMN, "Цена", ""),
        ),
        "<Form>Форма</Form>".to_owned(),
        part("Command", COMMAND, "Печать", ""),
    ];
    let catalog = part("Catalog", CATALOG, "Товары", &children.concat());
    let text = format!("\u{feff}<MetaDataObject xmlns=\"urn:x\">{catalog}</MetaDataObject>");
    put(&root, CATALOG_XML, &text);
    (tmp, root)
}

#[test]
fn a_command_has_its_own_rule() {
    let catalog: &[&str] = &["Catalogs/Товары"];
    let command: &[&str] = &[COMMAND_DIR];
    // The rules, then what is asked about for the module of the command and for the object's own.
    type Case<'a> = (&'a [(u32, u32)], &'a [&'a str], &'a [&'a str]);
    let cases: [Case<'_>; 5] = [
        (&[(1, CATALOG), (0, COMMAND)], command, &[]),
        (&[(0, CATALOG), (1, COMMAND)], &[], catalog),
        (&[(0, CATALOG), (2, COMMAND)], &[], catalog),
        // Without a record of its own.
        (&[(0, CATALOG), (1, ATTRIBUTE)], catalog, catalog),
        (&[(1, CATALOG)], &[], &[]),
    ];
    for (rules, of_command, of_object) in cases {
        let (_tmp, root) = with_parts(rules);
        let lock = SupportLock::default();
        let found = locked(&lock, &root, COMMAND_MODULE);
        assert_eq!(found, of_command, "{rules:?}");
        let found = locked(&lock, &root, OBJECT_MODULE);
        assert_eq!(found, of_object, "{rules:?}");
    }

    let (_tmp, root) = with_parts(&[(0, CATALOG), (1, COMMAND)]);
    let lock = SupportLock::default();
    // The description is the object's, and so is a command it does not have.
    assert_eq!(locked(&lock, &root, CATALOG_XML), catalog);
    let new = "Catalogs/Товары/Commands/Новая/Ext/CommandModule.bsl";
    assert_eq!(locked(&lock, &root, new), catalog);
}

#[test]
fn a_locked_part_is_asked_about_in_the_file_of_the_object() {
    for part in [ATTRIBUTE, SECTION, COLUMN, COMMAND] {
        for of_object in [1, 2] {
            let (_tmp, root) = with_parts(&[(of_object, CATALOG), (0, part)]);
            let lock = SupportLock::default();
            let state = lock.object(&root.join(CATALOG_XML));
            assert_eq!(state, Some(ObjectSupport::PartsLocked), "{part}");
            // The other files of the object have nothing of the part.
            assert!(locked(&lock, &root, OBJECT_MODULE).is_empty(), "{part}");
            let checked = lock.check(&root, &[root.join(CATALOG_XML)]);
            let [object] = checked.locked.as_slice() else {
                unreachable!("{part}: {checked:?}")
            };
            assert_eq!(object.name, "Catalogs/Товары");
            assert_eq!(object.state, ObjectSupport::PartsLocked);
            lock.agree(&checked.locked);
            assert!(locked(&lock, &root, CATALOG_XML).is_empty(), "{part}");
        }
    }
    // A locked form is described in its own file.
    let free = [(1, CATALOG), (0, FORM), (1, ATTRIBUTE), (2, COMMAND)];
    let (_tmp, root) = with_parts(&free);
    assert!(locked(&SupportLock::default(), &root, CATALOG_XML).is_empty());
}

#[test]
fn a_description_too_long_to_read_is_asked_about() {
    let (_tmp, root) = with_parts(&[(1, CATALOG)]);
    let lock = SupportLock::default();
    assert!(locked(&lock, &root, CATALOG_XML).is_empty());
    let file = fs::File::options()
        .write(true)
        .open(root.join(CATALOG_XML))
        .unwrap();
    file.set_len(crate::onec::support::parts::MAX_BYTES + 1)
        .unwrap();
    assert_eq!(locked(&lock, &root, CATALOG_XML), ["Catalogs/Товары"]);
}
