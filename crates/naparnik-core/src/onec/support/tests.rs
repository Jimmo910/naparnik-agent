use super::parse::parse;
use super::*;
use crate::permissions::shown_root;

#[cfg(test)]
mod edt;
#[cfg(test)]
mod lost;
#[cfg(test)]
mod parts;
#[cfg(test)]
mod shared_paths;

const CONFIGURATION: u32 = 1;
const CATALOG: u32 = 2;
const FORM: u32 = 3;
const MODULE: u32 = 4;

fn uuid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012x}")
}

fn id(n: u32) -> u128 {
    parse::uuid(&uuid(n)).unwrap()
}

/// A vendor with the configuration (one uuid) and `objects` as `(rule, object)`.
fn vendor(root: u32, objects: &[(u32, u32)]) -> String {
    let id = uuid(99);
    let mut out = format!(
        "{id},0,{id},\"1.0\",\"Фирма \"\"Ромашка\"\", {{тест}}\",\"Демо\",{},\r\n{root},0,{}",
        objects.len() + 1,
        uuid(CONFIGURATION)
    );
    for (rule, object) in objects {
        let object = uuid(*object);
        out.push_str(&format!(",{rule},0,{object},{object}"));
    }
    out
}

/// A file as the Configurator writes it: with numbers after the records.
fn file(vendors: &[String]) -> String {
    file_with_tail(vendors, 5 + 10 * vendors.len())
}

fn file_with_tail(vendors: &[String], numbers: usize) -> String {
    let blocks = vendors.join(",0,0,");
    let tail: String = [",1", ",0", ",0", ",2"]
        .into_iter()
        .cycle()
        .take(numbers)
        .collect();
    format!("\u{feff}{{6,0,{},{blocks}{tail}}}", vendors.len())
}

/// In a description: the name of its object, which [`put`] takes from the path.
const NAME: &str = "@name@";

fn describing(class: &str, n: u32) -> String {
    let id = uuid(n);
    format!(
        "\u{feff}<?xml version=\"1.0\"?><MetaDataObject xmlns=\"urn:x\"><{class} uuid=\"{id}\">\
         <Properties><Name>{NAME}</Name></Properties></{class}></MetaDataObject>"
    )
}

fn put(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let name = path.file_stem().unwrap().to_str().unwrap();
    fs::write(&path, text.replace(NAME, name)).unwrap();
}

/// A dump with a catalog, its form and a common module.
fn dump(root: &Path, support: Option<&str>) {
    let files = [
        (
            "Configuration.xml",
            describing("Configuration", CONFIGURATION),
        ),
        ("Catalogs/Товары.xml", describing("Catalog", CATALOG)),
        ("Catalogs/Товары/Forms/Форма.xml", describing("Form", FORM)),
        (
            "Catalogs/Товары/Forms/Форма/Ext/Form.xml",
            "<Form><Items/></Form>".to_owned(),
        ),
        // The name of the file that describes a dump.
        (
            "CommonModules/Configuration.xml",
            describing("CommonModule", MODULE),
        ),
    ];
    for (path, text) in files {
        put(root, path, &text);
    }
    if let Some(support) = support {
        put(root, "Ext/ParentConfigurations.bin", support);
    }
}

fn locked(lock: &SupportLock, root: &Path, path: &str) -> Vec<String> {
    let checked = lock.check(root, &[root.join(path)]);
    checked.locked.into_iter().map(|o| o.name).collect()
}

fn place() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    (tmp, root)
}

#[test]
fn the_strictest_vendor_wins() {
    let first = vendor(1, &[(0, CATALOG), (1, FORM), (2, MODULE)]);
    let second = vendor(2, &[(1, CATALOG), (0, FORM)]);
    let Support::Rules(rules) = parse(&file(&[first, second])) else {
        unreachable!()
    };
    let expected = [
        (CONFIGURATION, Rule::Editable),
        (CATALOG, Rule::Locked),
        (FORM, Rule::Locked),
        (MODULE, Rule::Removed),
    ];
    let expected: HashMap<u128, Rule> = expected.map(|(n, rule)| (id(n), rule)).into();
    assert_eq!(rules, expected);
}

#[test]
fn the_numbers_after_the_records_are_skipped() {
    let one = vec![vendor(1, &[(0, CATALOG), (1, FORM), (2, MODULE)])];
    let mut three = one.clone();
    three.push(vendor(1, &[(2, CATALOG)]));
    three.push(vendor(1, &[]));
    let expected = [
        (CONFIGURATION, Rule::Editable),
        (CATALOG, Rule::Locked),
        (FORM, Rule::Editable),
        (MODULE, Rule::Removed),
    ];
    let expected = Support::Rules(expected.map(|(n, rule)| (id(n), rule)).into());
    for vendors in [one, three] {
        for numbers in [0, 1, 2, 7, 15, 25, 35, 36] {
            let text = file_with_tail(&vendors, numbers);
            assert_eq!(parse(&text), expected, "{numbers}: {text}");
        }
        let good = file(&vendors);
        let body = good.strip_suffix('}').unwrap();
        for end in [
            "", ",", ",x}", ",}", ",\"1\"}", ",{1}}", "}}", "},1}", "} x",
        ] {
            let text = format!("{body}{end}");
            assert_eq!(parse(&text), Support::Unknown, "{end}");
        }
    }

    let locked = "{6,0,1,00000000-0000-4000-8000-000000000001,0,\
                  00000000-0000-4000-8000-000000000001,\"1.0\",\"Фирма\",\"Демо\",1,\
                  0,0,00000000-0000-4000-8000-000000000002,00000000-0000-4000-8000-000000000002,\
                  0,0,0,1,0,0,0,1,0,1,0,1,1,1,1}";
    let expected = Support::Rules([(id(CATALOG), Rule::Locked)].into());
    assert_eq!(parse(locked), expected);
}

#[test]
fn a_vendor_that_is_counted_but_missing_is_not_read_from_the_numbers() {
    let one = [vendor(1, &[(0, CATALOG)])];
    for numbers in [8, 9, 15, 25, 35] {
        for flag in ["0", "1"] {
            let text = file_with_tail(&one, numbers);
            let text = text.replacen("{6,0,1,", &format!("{{6,{flag},2,"), 1);
            assert_eq!(parse(&text), Support::Unknown, "{text}");
        }
    }
    // The separator and every field of the second vendor.
    let two = [vendor(1, &[(0, CATALOG)]), vendor(1, &[(1, FORM)])];
    let good = file(&two);
    assert!(matches!(parse(&good), Support::Rules(_)));
    let id = uuid(99);
    let second =
        format!(",0,0,{id},0,{id},\"1.0\",\"Фирма \"\"Ромашка\"\", {{тест}}\",\"Демо\",2,");
    let at = good.rfind(&second).unwrap();
    for (from, to) in [
        (",0,0,".to_owned(), ",x,0,"),
        (",0,0,".to_owned(), ",0,,"),
        (id.clone(), "0"),
        (
            format!("{id},0,"),
            "00000000-0000-4000-8000-000000000063,7,",
        ),
        (format!("{id},\"1.0\""), "0,\"1.0\""),
        ("\"1.0\"".to_owned(), "1.0"),
        ("\"Демо\"".to_owned(), "Демо"),
    ] {
        let broken = second.replacen(&from, to, 1);
        assert_ne!(broken, second, "{from}");
        let text = format!("{}{broken}{}", &good[..at], &good[at + second.len()..]);
        assert_eq!(parse(&text), Support::Unknown, "{text}");
    }
}

#[test]
fn nothing_else_is_taken_for_rules() {
    for empty in ["\u{feff}{6,0,0}", "{6,0,0}\r\n", "{6,0,0,0,0,0}"] {
        assert_eq!(parse(empty), Support::Absent, "{empty:?}");
    }
    let good = file(&[vendor(0, &[(0, CATALOG)])]);
    let bare = file_with_tail(&[vendor(0, &[(0, CATALOG)])], 0);
    let closed = good.replacen("{6,0,", "{6,1,", 1);
    assert_eq!(parse(&closed), Support::Closed);
    // The flag of the vendor in a closed configuration, and one that contradicts the first.
    let flags = [0, 1].map(|flag| format!("{},{flag},{}", uuid(99), uuid(99)));
    let closed_twice = closed.replacen(&flags[0], &flags[1], 1);
    assert_eq!(parse(&closed_twice), Support::Closed);
    let contradiction = good.replacen(&flags[0], &flags[1], 1);
    assert_ne!(contradiction, good);
    let no_records = format!("{{6,0,1,{},\"1\",\"V\",\"N\",0,0,1}}", flags[0]);
    let broken = [
        contradiction,
        no_records,
        String::new(),
        "\u{feff}".to_owned(),
        "\u{feff} \r\n".to_owned(),
        // Vendors that are not counted.
        good.replacen("{6,0,1,", "{6,0,0,", 1),
        closed.replacen("{6,1,1,", "{6,1,0,", 1),
        "{6,0,0,x}".to_owned(),
        "{6,0,0,}".to_owned(),
        "{6,0,0,\"1\"}".to_owned(),
        "{6,1,0}".to_owned(),
        "{6,1,1,".to_owned(),
        "{6,1,1,x}".to_owned(),
        "{6,1,1}".to_owned(),
        closed.replace("\"Демо\",2,", "\"Демо\",3,"),
        closed.replace('}', ",x}"),
        // Digits and hyphens in other places.
        good.replace(&uuid(CATALOG), "000000000000-4000-8000-0000-00000002"),
        "x".to_owned(),
        "{".to_owned(),
        "{6".to_owned(),
        "{6,0,-1}".to_owned(),
        "{6,0,\"1".to_owned(),
        good.replacen("{6,", "{7,", 1),
        good.replacen("{6,0,", "{6,5,", 1),
        good.replacen("{6,0,1,", "{6,0,4294967295,", 1),
        good.replacen("{6,0,1,", "{6,0,99999999999999999999,", 1),
        "{6,0,0,".to_owned(),
        // Cut between the two uuids of the last record.
        bare[..=bare.rfind(',').unwrap()].to_owned(),
        good.replace("\"Демо\",2,", "\"Демо\",1,"),
        good.replace("\"Демо\",2,", "\"Демо\",3,"),
        good.replace("\"Демо\",2,", "\"Демо\",4294967295,"),
        good.replace(",0,0,", ",7,0,"),
    ];
    for text in broken {
        assert_eq!(parse(&text), Support::Unknown, "{text}");
    }
    // Cut anywhere, it is refused and never panics.
    for text in [good, bare, closed] {
        for (end, _) in text.char_indices() {
            assert_eq!(parse(&text[..end]), Support::Unknown, "{end}");
        }
    }
}

#[test]
fn the_nearest_object_with_a_rule_decides() {
    let (_tmp, root) = place();
    let lock = SupportLock::default();
    dump(&root, Some(&file(&[vendor(0, &[(0, CATALOG), (1, FORM)])])));
    let form = "Catalogs/Товары/Forms/Форма";
    let cases: [(&str, &[&str]); 9] = [
        ("Catalogs/Товары.xml", &["Catalogs/Товары"]),
        ("Catalogs/Товары/Ext/ObjectModule.bsl", &["Catalogs/Товары"]),
        // A new form of a locked catalog.
        ("Catalogs/Товары/Forms/Новая.xml", &["Catalogs/Товары"]),
        ("Catalogs/Товары/Forms/Форма/Ext/Form/Module.bsl", &[]),
        ("Catalogs/Товары/Forms/Форма/Ext/Form.xml", &[]),
        ("Configuration.xml", &["Configuration"]),
        ("Ext/ManagedApplicationModule.bsl", &["Configuration"]),
        (
            "Ext/ParentConfigurations.bin",
            &["Ext/ParentConfigurations.bin"],
        ),
        ("CommonModules/Configuration/Ext/Module.bsl", &[]),
    ];
    for (path, expected) in cases {
        assert_eq!(locked(&lock, &root, path), expected, "{path}");
    }
    let state = |path: &str| lock.object(&root.join(path));
    assert_eq!(state("Catalogs/Товары.xml"), Some(ObjectSupport::Locked));
    assert_eq!(state(&format!("{form}.xml")), Some(ObjectSupport::Editable));
    let own = state("CommonModules/Configuration.xml");
    assert_eq!(own, Some(ObjectSupport::Own));

    // The file changed: it is read again.
    let removed = file(&[vendor(2, &[(2, CATALOG), (0, FORM), (0, MODULE)])]);
    put(&root, "Ext/ParentConfigurations.bin", &removed);
    assert_eq!(state("Catalogs/Товары.xml"), Some(ObjectSupport::Removed));
    let module = "CommonModules/Configuration/Ext/Module.bsl";
    assert_eq!(
        locked(&lock, &root, module),
        ["CommonModules/Configuration"]
    );
}

#[test]
fn one_agreement_holds_for_the_object_and_its_copies() {
    let (_tmp, root) = place();
    let text = file(&[vendor(0, &[(0, CATALOG), (0, FORM)])]);
    let (project, copy) = (root.join("project"), root.join("copy"));
    dump(&project, Some(&text));
    dump(&copy, Some(&text));
    let lock = SupportLock::default();
    let files = ["ObjectModule.bsl", "ManagerModule.bsl"]
        .map(|name| project.join("Catalogs/Товары/Ext").join(name));
    let checked = lock.check(&project, &files);
    assert_eq!(checked.locked.len(), 1);
    lock.agree(&checked.locked);
    assert!(locked(&lock, &project, "Catalogs/Товары.xml").is_empty());
    assert!(locked(&lock, &copy, "Catalogs/Товары/Ext/ObjectModule.bsl").is_empty());
    let form = "Catalogs/Товары/Forms/Форма.xml";
    assert_eq!(locked(&lock, &copy, form), ["Catalogs/Товары/Forms/Форма"]);
}

#[test]
fn a_closed_configuration_is_locked_as_a_whole() {
    let (_tmp, root) = place();
    let text = file(&[vendor(1, &[(1, CATALOG)])]).replacen("{6,0,", "{6,1,", 1);
    dump(&root, Some(&text));
    let lock = SupportLock::default();
    let checked = lock.check(
        &root,
        &[root.join("CommonModules/Configuration/Ext/Module.bsl")],
    );
    assert_eq!(checked.locked.len(), 1);
    assert_eq!(checked.locked[0].state, ObjectSupport::Closed);
    let state = lock.object(&root.join("Catalogs/Товары.xml"));
    assert_eq!(state, Some(ObjectSupport::Closed));
    assert!(locked(&lock, &root, "docs/readme.md").is_empty());
    // A new object belongs to the configuration.
    for path in ["Catalogs/Новый.xml", "Catalogs/Новый/Ext/ObjectModule.bsl"] {
        assert_eq!(locked(&lock, &root, path), ["Configuration"], "{path}");
    }
}

#[test]
fn an_external_processor_next_to_a_closed_configuration_is_free() {
    let (_tmp, root) = place();
    let closed = file(&[vendor(1, &[])]).replacen("{6,0,", "{6,1,", 1);
    dump(&root, Some(&closed));
    for (n, class) in [(7, "ExternalDataProcessor"), (8, "ExternalReport")] {
        put(&root, &format!("tools/{class}.xml"), &describing(class, n));
        let form = format!("tools/{class}/Forms/Форма.xml");
        put(&root, &form, &describing("Form", n + 10));
        let module = format!("tools/{class}/Ext/ObjectModule.bsl");
        for path in [format!("tools/{class}.xml"), form, module] {
            let checked = SupportLock::default().check(&root, &[root.join(&path)]);
            assert!(checked.locked.is_empty(), "{path}");
            assert!(checked.warnings.is_empty(), "{path}");
        }
    }
}

#[test]
fn a_dump_made_among_the_objects_does_not_unlock_them() {
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(0, &[(0, CATALOG)])])));
    let lock = SupportLock::default();
    let module = "Catalogs/Товары/Ext/ObjectModule.bsl";
    for inner in ["Catalogs", "Catalogs/Товары", "Catalogs/Товары/Ext"] {
        let inner = root.join(inner);
        put(
            &inner,
            "Configuration.xml",
            &describing("Configuration", 50),
        );
        put(&inner, "Ext/ParentConfigurations.bin", "{6,0,0}");
        assert_eq!(locked(&lock, &root, module), ["Catalogs/Товары"]);
    }
    // Nor does breaking the file that describes the dump.
    put(&root, "Configuration.xml", "x");
    assert_eq!(locked(&lock, &root, module), ["Catalogs/Товары"]);
}

#[test]
fn a_yes_for_one_dump_is_not_for_another() {
    let (_tmp, root) = place();
    let text = file(&[vendor(0, &[(0, CATALOG)])]);
    for name in ["a", "b"] {
        dump(&root.join(name), Some(&text));
    }
    let lock = SupportLock::default();
    let paths = ["Catalogs/Товары.xml", "Ext/ParentConfigurations.bin"];
    let first = lock.check(&root, &paths.map(|path| root.join("a").join(path)));
    let names: Vec<&str> = first.locked.iter().map(|o| o.name.as_str()).collect();
    let expected = ["a/Catalogs/Товары", "a/Ext/ParentConfigurations.bin"];
    assert_eq!(names, expected);
    lock.agree(&first.locked);
    for path in paths {
        assert!(locked(&lock, &root, &format!("a/{path}")).is_empty());
        assert_eq!(locked(&lock, &root, &format!("b/{path}")).len(), 1);
    }
}

#[test]
fn one_key_per_object_in_a_linked_dump() {
    let (tmp, root) = place();
    let rules = file(&[vendor(1, &[(0, CATALOG)])]);
    dump(&root.join("src"), Some(&rules));
    naparnik_testkit::link_dir(&tmp.path().join("src"), &tmp.path().join("cf")).unwrap();
    let lock = SupportLock::default();
    for (path, name) in [
        ("Catalogs/Товары.xml", "src/Catalogs/Товары"),
        (
            "Ext/ParentConfigurations.bin",
            "src/Ext/ParentConfigurations.bin",
        ),
    ] {
        let files = ["cf", "src"].map(|dir| root.join(dir).join(path));
        let checked = lock.check(&root, &files);
        assert_eq!(checked.locked.len(), 1, "{checked:?}");
        assert_eq!(checked.locked[0].name, name);
        lock.agree(&checked.locked);
        assert!(lock.check(&root, &files).locked.is_empty());
    }
}

#[test]
fn a_future_dump_has_one_place_below_a_linked_directory() {
    let (tmp, root) = place();
    fs::create_dir(root.join("sources")).unwrap();
    naparnik_testkit::link_dir(&tmp.path().join("sources"), &tmp.path().join("alias")).unwrap();
    let paths =
        ["alias", "sources"].map(|dir| root.join(dir).join("new/Ext/ParentConfigurations.bin"));
    let checked = SupportLock::default().check(&root, &paths);
    assert_eq!(checked.locked.len(), 1, "{checked:?}");
    assert_eq!(
        checked.locked[0].name,
        "sources/new/Ext/ParentConfigurations.bin"
    );
}

#[cfg(windows)]
#[test]
fn metadata_reads_regular_files_on_a_volume_without_final_names() {
    let (tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, &[(0, CATALOG)])])));
    let path = root.join("Ext/ParentConfigurations.bin");
    let lock = SupportLock::default();
    let read = || {
        lock.metadata_with(&root, &path, |_| {
            Err(std::io::Error::from(ErrorKind::Unsupported))
        })
    };
    assert!(matches!(*read(), Support::Rules(_)));
    fs::rename(root.join("Ext"), root.join("other")).unwrap();
    naparnik_testkit::link_dir(&tmp.path().join("other"), &tmp.path().join("Ext")).unwrap();
    assert_eq!(*read(), Support::Unknown);
}

#[test]
fn the_place_of_a_dump_is_seen_from_the_project() {
    let (_tmp, root) = place();
    let (project, dump) = (root.join("project"), root.join("project/src/cf"));
    assert_eq!(relative(&project, &project), Path::new(""));
    assert_eq!(relative(&dump, &project), Path::new("src/cf"));
    assert_eq!(relative(&project, &dump), Path::new("../.."));
    let other = root.join("other");
    assert_eq!(relative(&other, &project), other);
}

#[test]
fn no_question_without_support_or_with_the_check_off() {
    let (_tmp, root) = place();
    let lock = SupportLock::default();
    let module = "Catalogs/Товары/Ext/ObjectModule.bsl";
    for support in [None, Some("\u{feff}{6,0,0,0,0,0}")] {
        dump(&root, support);
        let checked = lock.check(&root, &[root.join(module)]);
        assert!(checked.locked.is_empty() && checked.warnings.is_empty());
        assert_eq!(lock.object(&root.join("Catalogs/Товары.xml")), None);
    }
    // An extension inside the directory of a configuration on support.
    dump(&root, Some(&file(&[vendor(0, &[(0, CATALOG)])])));
    dump(&root.join("extension"), None);
    assert!(locked(&lock, &root, &format!("extension/{module}")).is_empty());
    assert_eq!(locked(&lock, &root, module), ["Catalogs/Товары"]);
    let off = SupportLock::new(SupportMode::Off);
    assert!(locked(&off, &root, module).is_empty());
    // Not a dump at all.
    let (_tmp, other) = place();
    assert!(locked(&lock, &other, module).is_empty());
}

#[test]
fn an_unreadable_support_file_opens_nothing() {
    let good = file(&[vendor(1, &[(1, CATALOG), (1, FORM)])]);
    let garbage = good.replace('}', ",x}");
    let cut = &good[..good.len() - 1];
    let uncounted = good.replacen("{6,0,1,", "{6,0,0,", 1);
    for support in [
        "",
        "\u{feff}",
        " \r\n",
        "{8,0,1}",
        "{6,1,1,",
        garbage.as_str(),
        cut,
        uncounted.as_str(),
    ] {
        let (_tmp, root) = place();
        dump(&root, Some(support));
        let lock = SupportLock::default();
        let form = "Catalogs/Товары/Forms/Форма";
        for (path, name) in [
            ("Catalogs/Товары.xml", "Catalogs/Товары"),
            ("Catalogs/Товары/Ext/ObjectModule.bsl", "Catalogs/Товары"),
            ("Catalogs/Товары/Forms/Форма/Ext/Form.xml", form),
            ("Catalogs/Новый/Ext/ObjectModule.bsl", "Configuration"),
            ("Catalogs/Новый.xml", "Configuration"),
            ("Configuration.xml", "Configuration"),
        ] {
            let checked = lock.check(&root, &[root.join(path)]);
            let [object] = checked.locked.as_slice() else {
                unreachable!("{path}: {checked:?}")
            };
            assert_eq!(object.name, name, "{path}");
            assert_eq!(object.state, ObjectSupport::Unknown, "{path}");
        }
        assert!(locked(&lock, &root, "docs/readme.md").is_empty());
        // One yes is enough for an object here too.
        let module = "Catalogs/Товары/Ext/ObjectModule.bsl";
        lock.agree(&lock.check(&root, &[root.join(module)]).locked);
        assert!(locked(&lock, &root, module).is_empty());
        assert_eq!(locked(&lock, &root, &format!("{form}.xml")), [form]);
        let off = SupportLock::new(SupportMode::Off);
        assert!(locked(&off, &root, module).is_empty());
    }
}

#[test]
fn a_problem_is_told_once() {
    let (_tmp, root) = place();
    dump(&root, Some("{8,0,1}"));
    let lock = SupportLock::default();
    let module = root.join("Catalogs/Товары/Ext/ObjectModule.bsl");
    let first = lock.check(&root, std::slice::from_ref(&module));
    assert_eq!(first.warnings.len(), 1);
    assert!(first.warnings[0].contains("ParentConfigurations.bin"));
    assert!(lock.check(&root, &[module]).warnings.is_empty());
    let state = lock.object(&root.join("Catalogs/Товары.xml"));
    assert_eq!(state, Some(ObjectSupport::Unknown));
}

#[test]
fn a_warning_names_the_support_file_like_the_objects() {
    let (_tmp, root) = place();
    dump(&root, Some(""));
    let module = [root.join("Catalogs/Товары/Ext/ObjectModule.bsl")];
    let warnings = |project: &Path| SupportLock::default().check(project, &module).warnings;
    let inside = warnings(&root).join("\n");
    let start = "не удалось прочитать файл поддержки Ext/ParentConfigurations.bin: ";
    assert!(inside.starts_with(start), "{inside}");
    // A dump outside the project is named by its whole path, without what Windows adds to it.
    let (_other, project) = place();
    let outside = warnings(&project).join("\n");
    let whole = format!(" {}/Ext/ParentConfigurations.bin: ", shown_root(&root));
    assert!(outside.contains(&whole), "{outside}");
    assert!(!outside.contains(r"\\?\"), "{outside}");
    let asked = SupportLock::default().check(&project, &module).locked;
    let name = format!("{}/Catalogs/Товары", shown_root(&root));
    assert_eq!(asked[0].name, name);
}

/// Checks that the one object asked about for `path` is `name` in `state`.
#[track_caller]
fn assert_asked(root: &Path, path: &str, name: &str, state: ObjectSupport) {
    let checked = SupportLock::default().check(root, &[root.join(path)]);
    let [object] = checked.locked.as_slice() else {
        unreachable!("{path}: {checked:?}")
    };
    assert_eq!(
        (object.name.as_str(), object.state),
        (name, state),
        "{path}"
    );
}

#[test]
fn approvals_use_the_full_catalog_path() {
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, &[(0, CATALOG)])])));
    let lock = SupportLock::default();
    let suffix = "я".repeat(79);
    let files = ["А", "Б"]
        .map(|prefix| root.join(format!("Catalogs/{prefix}{suffix}/Ext/ObjectModule.bsl")));
    let first = lock.check(&root, &files[..1]);
    assert_eq!(first.locked.len(), 1);
    lock.agree(&first.locked);
    assert!(lock.check(&root, &files[..1]).locked.is_empty());
    assert_eq!(lock.check(&root, &files[1..]).locked.len(), 1);
    assert_eq!(SupportLock::default().check(&root, &files).locked.len(), 2);
}

#[test]
fn an_object_that_is_not_described_is_asked_about() {
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, &[(0, CATALOG)])])));
    let lock = SupportLock::default();
    let unknown = ObjectSupport::Undescribed;
    for name in ["Нет", "Тоже"] {
        let path = format!("Catalogs/{name}/Ext/ObjectModule.bsl");
        let name = format!("Catalogs/{name}");
        assert_asked(&root, &path, &name, unknown);
        // Once for each of them, whatever was answered about another one.
        let checked = lock.check(&root, &[root.join(&path)]);
        assert_eq!(checked.locked.len(), 1);
        assert!(checked.warnings.is_empty());
        assert_eq!(locked(&lock, &root, &path), [name]);
        lock.agree(&checked.locked);
        assert!(locked(&lock, &root, &path).is_empty());
    }
    for free in [
        "docs/ext/readme.md",
        "Catalogs/readme.md",
        // A new object, which the configuration does not name.
        "Catalogs/Новый.xml",
    ] {
        assert!(locked(&lock, &root, free).is_empty(), "{free}");
    }

    // A patch that brings the new object whole.
    let whole = [
        "Catalogs/Новый/Ext/ObjectModule.bsl",
        "Catalogs/Новый/Forms/Форма/Ext/Form.xml",
        "Catalogs/Новый.xml",
    ];
    let files = whole.map(|path| root.join(path));
    assert!(lock.check(&root, &files).locked.is_empty());
    assert_eq!(lock.check(&root, &files[..2]).locked.len(), 2);

    // The description of the locked catalog is lost: the configuration still names it, however
    // the name is written.
    let configuration = |children: &str| {
        let id = uuid(CONFIGURATION);
        let text = format!(
            "<MetaDataObject><Configuration uuid=\"{id}\"><ChildObjects>{children}</ChildObjects>\
             </Configuration></MetaDataObject>"
        );
        put(&root, "Configuration.xml", &text);
    };
    let (file, name) = ("Catalogs/Мойка.xml", "Catalogs/Мойка");
    let module = "Catalogs/Мойка/Ext/ObjectModule.bsl";
    configuration("<Document>Мойка</Document>");
    assert!(locked(&lock, &root, file).is_empty());
    for known in ["Мойка", "мойка", "Мои\u{306}ка"] {
        configuration(&format!("<Catalog>{known}</Catalog>"));
        assert_asked(&root, file, name, unknown);
        // Also with other files of it in one patch.
        let files = [module, file].map(|path| root.join(path));
        let checked = SupportLock::default().check(&root, &files);
        assert_eq!(checked.locked.len(), 1);
    }
    // Nor is it known what a damaged description of the configuration would name.
    configuration("<Catalog>Другой</Catalog><x>");
    assert_asked(&root, file, name, unknown);
    // A description without a uuid that can be read.
    for id in [
        "",
        "uuid=\"x\"",
        "uuid=00000000-0000-4000-8000-000000000002",
    ] {
        let text = format!("<MetaDataObject><Catalog {id}></Catalog></MetaDataObject>");
        put(&root, file, &text);
        for path in [file, module] {
            assert_asked(&root, path, name, unknown);
        }
    }
}

#[test]
fn a_description_of_another_object_does_not_unlock_this_one() {
    let (_tmp, root) = place();
    dump(
        &root,
        Some(&file(&[vendor(1, &[(0, CATALOG), (1, MODULE)])])),
    );
    let unknown = ObjectSupport::Undescribed;
    let xml = "Catalogs/Товары.xml";
    let module = "Catalogs/Товары/Ext/ObjectModule.bsl";
    for (class, n, name) in [
        // The vendor's editable one, one that is not his, one of another kind.
        ("Catalog", MODULE, "Другой"),
        ("Catalog", 50, "Другой"),
        ("Document", 50, "Товары"),
        ("CatalogForm", 50, "Товары"),
        ("Catalog", MODULE, ""),
    ] {
        let text = describing(class, n).replace(NAME, name);
        put(&root, xml, &text);
        for path in [xml, module] {
            assert_asked(&root, path, "Catalogs/Товары", unknown);
        }
    }
    put(
        &root,
        xml,
        &describing("Catalog", 50).replace(NAME, "товары"),
    );
    assert!(locked(&SupportLock::default(), &root, module).is_empty());

    // Kinds with like names.
    for (dir, right, wrong) in [
        ("CommonModules", "CommonModule", "CommonForm"),
        ("Documents", "Document", "DocumentJournal"),
        (
            "ChartsOfAccounts",
            "ChartOfAccounts",
            "ChartOfCalculationTypes",
        ),
        ("StyleItems", "StyleItem", "Style"),
        ("FilterCriteria", "FilterCriterion", "FilterCriteria"),
        ("BusinessProcesses", "BusinessProcess", "BusinessProcesse"),
    ] {
        let name = format!("{dir}/Общий");
        let path = format!("{name}.xml");
        put(&root, &path, &describing(right, 50));
        assert!(locked(&SupportLock::default(), &root, &path).is_empty());
        put(&root, &path, &describing(wrong, 50));
        assert_asked(&root, &path, &name, unknown);
    }
}

/// It is the one of another vendor, or of none.
#[test]
fn a_configuration_unknown_to_the_support_file_is_asked_about() {
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, &[(1, CATALOG)])])));
    let unknown = ObjectSupport::Undescribed;
    put(&root, "Configuration.xml", &describing("Configuration", 50));
    for path in ["Configuration.xml", "Ext/SessionModule.bsl"] {
        assert_asked(&root, path, "Configuration", unknown);
    }
}

/// Wherever the program would read the state from, also before there is any.
#[test]
fn a_support_file_is_asked_about_before_it_is_there() {
    let (_tmp, root) = place();
    let state = ObjectSupport::SupportFile;
    let files = [
        "Ext/ParentConfigurations.bin",
        "src/Ext/ParentConfigurations.bin",
        "src/Configuration/Configuration.distr",
        "src/Configuration/ParentConfigurations.bin",
        "src/Catalogs/Товары/Ext/ParentConfigurations.bin",
    ];
    for path in files {
        assert_asked(&root, path, path, state);
    }
    for support in [None, Some("{6,0,0}"), Some("{8,0,1}")] {
        dump(&root.join("src"), support);
        for path in files {
            assert_asked(&root, path, path, state);
        }
    }
    let off = SupportLock::new(SupportMode::Off);
    assert!(locked(&off, &root, files[0]).is_empty());
    for other in ["ParentConfigurations.bin", "docs/Configuration.distr"] {
        assert!(locked(&SupportLock::default(), &root, other).is_empty());
    }
}

/// The dump is the root of a repository that has more in it.
#[test]
fn other_directories_of_the_project_are_not_asked_about() {
    let rules = file(&[vendor(0, &[(0, CATALOG)])]);
    let closed = rules.replacen("{6,0,", "{6,1,", 1);
    for support in [rules.as_str(), closed.as_str(), "{8,0,1}"] {
        let (_tmp, root) = place();
        dump(&root, Some(support));
        put(&root, "reports/old.xml", "<testsuites/>");
        let lock = SupportLock::default();
        for free in [
            "tasks/plan.md",
            "tasks/2026/plan.md",
            "tasks/2026/12/24/plan.md",
            "reports/allure/index.html",
            "reports/allure/data/results.xml",
            "reports/old.xml",
            "reports/new.xml",
            "documents/spec/templates/letter.md",
            "Reports/Sales/readme.md",
            "Documents/readme.md",
            "src/catalogs.rs",
            "readme.md",
        ] {
            let found = locked(&lock, &root, free);
            assert!(found.is_empty(), "{free}: {found:?}, {support}");
        }
        // What only a dump has is asked about.
        for path in [
            "Reports/Sales/Ext/ObjectModule.bsl",
            "Reports/Sales/Forms/Main/Ext/Form/Module.bsl",
            "Reports/Sales/Forms/Main.xml",
            "Interfaces/Main/Ext/Interface.xml",
        ] {
            assert_eq!(locked(&lock, &root, path).len(), 1, "{path}, {support}");
        }
    }
}

#[test]
fn the_description_of_the_configuration_is_guarded_when_it_is_lost() {
    let rules = file(&[vendor(1, &[(1, CATALOG)])]);
    let closed = rules.replacen("{6,0,", "{6,1,", 1);
    for (support, state) in [
        (rules.as_str(), ObjectSupport::Undescribed),
        (closed.as_str(), ObjectSupport::Closed),
        ("{8,0,1}", ObjectSupport::Unknown),
    ] {
        let (_tmp, root) = place();
        dump(&root, Some(support));
        let description = root.join("Configuration.xml");
        let broken = [
            None,
            Some(""),
            Some("<MetaDataObject><Configuration/></MetaDataObject>"),
            Some("<<<<<<< HEAD\n<MetaDataObject>"),
        ];
        for text in broken {
            match text {
                None => fs::rename(&description, root.join("old.xml")).unwrap(),
                Some(text) => fs::write(&description, text).unwrap(),
            }
            for path in ["Configuration.xml", "Ext/SessionModule.bsl"] {
                assert_asked(&root, path, "Configuration", state);
            }
        }
    }
}

/// What is in the place of the support file and cannot be read is not a missing one, also when the
/// description of the configuration is broken too.
#[test]
fn a_support_file_that_cannot_be_opened_is_not_a_missing_one() {
    let bin = Path::new("Ext/ParentConfigurations.bin");
    let check = |root: &Path| {
        for configuration in [describing("Configuration", CONFIGURATION), "x".to_owned()] {
            put(root, "Configuration.xml", &configuration);
            let module = "Catalogs/Товары/Ext/ObjectModule.bsl";
            assert_asked(root, module, "Catalogs/Товары", ObjectSupport::Unknown);
        }
    };
    let (_tmp, root) = place();
    dump(&root, None);
    fs::create_dir_all(root.join(bin)).unwrap();
    check(&root);

    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        let (_tmp, root) = place();
        dump(&root, None);
        // First the directory, then the file.
        symlink("nowhere", root.join("Ext")).unwrap();
        check(&root);
        fs::rename(root.join("Ext"), root.join("old")).unwrap();
        fs::create_dir(root.join("Ext")).unwrap();
        symlink("nowhere", root.join(bin)).unwrap();
        check(&root);

        let (_tmp, root) = place();
        dump(&root, Some(&file(&[vendor(1, &[(1, CATALOG)])])));
        let closed = fs::Permissions::from_mode(0o000);
        fs::set_permissions(root.join(bin), closed).unwrap();
        // The superuser reads it all the same.
        if fs::File::open(root.join(bin)).is_err() {
            check(&root);
        }
    }
}

/// The file system ignores the case of names there.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn another_case_of_a_path_is_the_same_object() {
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(0, &[(0, CATALOG)])])));
    let lock = SupportLock::default();
    let path = "catalogs/товары/ext/objectmodule.bsl";
    assert_eq!(locked(&lock, &root, path).len(), 1);
    let path = "ext/parentconfigurations.BIN";
    assert_eq!(locked(&lock, &root, path), ["Ext/ParentConfigurations.bin"]);
}

#[cfg(windows)]
#[test]
fn a_path_with_backslashes_is_understood() {
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(0, &[(0, CATALOG)])])));
    let path = r"Catalogs\Товары\Ext\ObjectModule.bsl";
    let lock = SupportLock::default();
    assert_eq!(locked(&lock, &root, path), ["Catalogs/Товары"]);
}

#[test]
fn the_status_is_one_line_per_configuration() {
    let (_tmp, root) = place();
    dump(&root, None);
    let line = |lock: &SupportLock| {
        let detected = crate::onec::detect(&root);
        lock.status(&root, detected.detection.roots())
    };
    let lock = SupportLock::default();
    assert_eq!(line(&lock), ["конфигурация не на поддержке"]);
    let rules = file(&[vendor(1, &[(0, CATALOG), (0, FORM), (2, MODULE)])]);
    put(&root, "Ext/ParentConfigurations.bin", &rules);
    let expected =
        "на замке: 2, редактируется: 1, снято с поддержки: 1 (вместе с реквизитами и формами)";
    assert_eq!(line(&lock), [expected]);
    let off = SupportLock::new(SupportMode::Off);
    assert!(line(&off)[0].ends_with("(onec.support = \"off\")"));
    let three = [
        vendor(1, &[(0, CATALOG)]),
        vendor(1, &[(0, FORM)]),
        vendor(1, &[(2, MODULE)]),
    ];
    put(&root, "Ext/ParentConfigurations.bin", &file(&three));
    assert_eq!(line(&lock), [expected]);

    // Several dumps are told apart.
    let (_tmp, root) = place();
    dump(&root.join("a"), None);
    dump(&root.join("b"), Some(&rules));
    let detected = crate::onec::detect(&root);
    let lines = lock.status(&root, detected.detection.roots());
    let expected = [
        "a: конфигурация не на поддержке".to_owned(),
        format!("b: {expected}"),
    ];
    assert_eq!(lines, expected);
}
