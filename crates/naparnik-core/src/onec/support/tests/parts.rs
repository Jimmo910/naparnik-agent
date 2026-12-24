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
    let unknown = ObjectSupport::Undescribed;
    assert_asked(&root, CATALOG_XML, "Catalogs/Товары", unknown);
    assert_asked(&root, COMMAND_MODULE, COMMAND_DIR, unknown);
    assert!(locked(&lock, &root, OBJECT_MODULE).is_empty());
}

/// What is locked may be behind the place where the description of the catalog is broken.
#[test]
fn a_description_not_read_to_its_end_is_asked_about() {
    let rules = [(1, CATALOG), (0, ATTRIBUTE), (0, COMMAND)];
    let (_tmp, root) = with_parts(&rules);
    let good = fs::read_to_string(root.join(CATALOG_XML)).unwrap();
    // The place of the attribute, the first of the parts.
    let part = good.find("<Attribute").unwrap();
    let at = |insert: &str| format!("{}{insert}{}", &good[..part], &good[part..]);
    let broken = [
        // Cut between two tags, in a tag, before the end of the root.
        good[..part].to_owned(),
        good[..part + 5].to_owned(),
        good.replace("</MetaDataObject>", ""),
        at("<<<<<<< HEAD\n"),
        at("<<<<<<< HEAD\n<Form/>\n=======\n"),
        at("</Properties>"),
        at("<Form a=b/>"),
        at("<Form a=\"1\" a=\"2\"/>"),
        at("<Form>&unknown;</Form>"),
        at("<Form uuid=\"x\"/>"),
        format!("{good}{good}"),
        format!("{good}rest"),
    ];
    let unknown = ObjectSupport::Undescribed;
    for text in broken {
        put(&root, CATALOG_XML, &text);
        let lock = SupportLock::default();
        let state = lock.object(&root.join(CATALOG_XML));
        // The attribute may have been found locked before the damage.
        assert!(
            matches!(
                state,
                Some(ObjectSupport::Undescribed | ObjectSupport::PartsLocked)
            ),
            "{state:?}: {text}"
        );
        // Other files of the catalog do not depend on the rest of its description.
        assert!(locked(&lock, &root, OBJECT_MODULE).is_empty(), "{text}");
        let element = text.contains("<Form uuid");
        if !element {
            assert_asked(&root, COMMAND_MODULE, COMMAND_DIR, unknown);
        }
    }
    // Not UTF-8.
    let mut bytes = good.clone().into_bytes();
    bytes.insert(part, 0xff);
    fs::write(root.join(CATALOG_XML), bytes).unwrap();
    assert_asked(&root, COMMAND_MODULE, COMMAND_DIR, unknown);
    assert_asked(&root, CATALOG_XML, "Catalogs/Товары", unknown);

    // A form the damaged catalog may name; its own file, while it is there, is enough.
    let form = "Catalogs/Товары/Forms/Форма";
    let module = format!("{form}/Ext/Form/Module.bsl");
    assert!(locked(&SupportLock::default(), &root, &module).is_empty());
    let description = root.join(format!("{form}.xml"));
    fs::rename(&description, root.join("old.xml")).unwrap();
    assert_asked(&root, &module, form, unknown);
    // The whole catalog names it.
    put(&root, CATALOG_XML, &good);
    for path in [module, format!("{form}.xml")] {
        assert_asked(&root, &path, form, unknown);
    }
    let new = "Catalogs/Товары/Forms/Новая/Ext/Form/Module.bsl";
    assert!(locked(&SupportLock::default(), &root, new).is_empty());
}

/// Nothing in an object that is not the vendor's is his: its files can be written in any order.
#[test]
fn a_new_object_is_free_with_all_its_parts() {
    let (_tmp, root) = with_parts(&[]);
    let text = fs::read_to_string(root.join(CATALOG_XML)).unwrap();
    let form = "Catalogs/Товары/Forms/Форма";
    fs::rename(root.join(format!("{form}.xml")), root.join("old.xml")).unwrap();
    let lock = SupportLock::default();
    for text in [text.as_str(), &text[..text.len() - 1]] {
        put(&root, CATALOG_XML, text);
        for path in [CATALOG_XML, COMMAND_MODULE, &format!("{form}.xml")] {
            assert!(locked(&lock, &root, path).is_empty(), "{path}");
        }
    }
}

#[test]
fn a_name_is_the_same_in_every_spelling() {
    let (_tmp, root) = with_parts(&[(1, CATALOG), (0, COMMAND)]);
    let good = fs::read_to_string(root.join(CATALOG_XML)).unwrap();
    for (described, dir) in [
        ("Мойка", "Мои\u{306}ка"),
        ("Мои\u{306}ка", "Мойка"),
        ("мойка", "МОЙКА"),
        ("<![CDATA[Мойка]]>", "Мойка"),
    ] {
        put(&root, CATALOG_XML, &good.replace("Печать", described));
        let path = format!("Catalogs/Товары/Commands/{dir}/Ext/CommandModule.bsl");
        let found = locked(&SupportLock::default(), &root, &path);
        assert_eq!(found, [format!("Catalogs/Товары/Commands/{dir}")]);
    }
}

#[test]
fn a_file_beside_a_command_does_not_describe_it() {
    const STRAY: u32 = 14;
    const COMMON: u32 = 15;
    let rules = [(1, CATALOG), (0, COMMAND), (1, STRAY), (0, COMMON)];
    let (_tmp, root) = with_parts(&rules);
    let stray = format!("{COMMAND_DIR}.xml");
    put(&root, &stray, &describing("Command", STRAY));
    for path in [COMMAND_MODULE, stray.as_str()] {
        assert_asked(&root, path, COMMAND_DIR, ObjectSupport::Locked);
    }
    // Nor do other files in the directories of an object describe anything.
    let (_tmp, root) = with_parts(&[(0, CATALOG), (1, STRAY)]);
    let locked = ObjectSupport::Locked;
    for stray in ["Catalogs.xml", "Catalogs/Товары/Ext.xml"] {
        put(&root, stray, &describing("Catalog", STRAY));
        assert_asked(&root, OBJECT_MODULE, "Catalogs/Товары", locked);
    }
    // A common command has a file of its own.
    let (_tmp, root) = with_parts(&[(1, CATALOG), (0, COMMON)]);
    let common = "CommonCommands/Печать";
    put(
        &root,
        &format!("{common}.xml"),
        &describing("CommonCommand", COMMON),
    );
    let module = format!("{common}/Ext/CommandModule.bsl");
    assert_asked(&root, &module, common, locked);
}

#[test]
fn a_command_described_twice_has_no_known_rule() {
    let (_tmp, root) = with_parts(&[(1, CATALOG), (0, COMMAND), (1, SECTION)]);
    let good = fs::read_to_string(root.join(CATALOG_XML)).unwrap();
    let command = part("Command", COMMAND, "Печать", "");
    for twice in [
        format!("{}{command}", part("Command", SECTION, "Печать", "")),
        format!("{command}{}", part("Command", SECTION, "Печать", "")),
    ] {
        put(&root, CATALOG_XML, &good.replace(&command, &twice));
        let unknown = ObjectSupport::Undescribed;
        assert_asked(&root, COMMAND_MODULE, COMMAND_DIR, unknown);
    }
}
