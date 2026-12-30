//! The support in a 1C:EDT project.

use super::*;

const TEMPLATE: u32 = 5;
const COMMAND: u32 = 6;
const COMMON_FORM: u32 = 7;

const USED: &str = " used=\"true\"";
const ALLOWED: &str = " userMode=\"ChangesAllowed\" used=\"true\"";
const CANCELLED: &str = " userMode=\"Cancelled\" used=\"true\"";
const DISTRIBUTIVE: &str = " fileState=\"Distributive\"";

const DISTR: &str = "src/Configuration/Configuration.distr";
const BIN: &str = "src/Configuration/ParentConfigurations.bin";
const MODULE_OF_CATALOG: &str = "src/Catalogs/Товары/ObjectModule.bsl";
const FORM_DIR: &str = "src/Catalogs/Товары/Forms/Форма";

/// A `Configuration.distr`: the attributes of its root and, for each vendor, the objects with
/// the attributes of their items.
fn support(root: &str, vendors: &[&[(u32, &str)]]) -> String {
    let mut out = format!(
        "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<distributionSupport:DistributionSupport \
         xmlns:distributionSupport=\"http://g5.1c.ru/v8/dt/distribution/model\" version=\"6\"{root}>"
    );
    for items in vendors {
        let id = uuid(99);
        out.push_str(&format!(
            "\n<parentConfigurationInfos id=\"{id}\" providerName=\"Фирма &quot;Ромашка&quot;\">\
             <rules newObjectsWithFreeMode=\"Cancelled\"/><supportLanguages/>"
        ));
        for (object, attributes) in *items {
            let object = uuid(*object);
            // The uuid at the vendor is another one.
            let parent = uuid(98);
            out.push_str(&format!(
                "\n<items userId=\"{object}\" parentId=\"{parent}\"{attributes}/>"
            ));
        }
        out.push_str("</parentConfigurationInfos>");
    }
    out.push_str("</distributionSupport:DistributionSupport>");
    out
}

/// A description with `parts` as `(element, uuid, name)`.
fn mdo(class: &str, n: u32, parts: &[(&str, u32, &str)]) -> String {
    let id = uuid(n);
    let mut out = format!(
        "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<mdclass:{class} \
         xmlns:mdclass=\"http://g5.1c.ru/v8/dt/metadata/mdclass\" uuid=\"{id}\"><name>{NAME}</name>"
    );
    for (element, n, name) in parts {
        let id = uuid(*n);
        out.push_str(&format!(
            "<{element} uuid=\"{id}\"><name>{name}</name><synonym><key>ru</key></synonym></{element}>"
        ));
    }
    out.push_str(&format!("</mdclass:{class}>"));
    out
}

/// A project with a catalog and its parts, a common module and a common form.
fn project(root: &Path, distr: Option<&str>) {
    let parts = [
        // An attribute with the name of the form.
        ("attributes", 20, "Форма"),
        ("forms", FORM, "Форма"),
        ("templates", TEMPLATE, "Макет"),
        ("commands", COMMAND, "Команда"),
    ];
    let files = [
        (
            ".project",
            "<projectDescription><natures><nature>\
             com._1c.g5.v8.dt.core.V8ConfigurationNature</nature></natures></projectDescription>"
                .to_owned(),
        ),
        (
            "src/Configuration/Configuration.mdo",
            mdo("Configuration", CONFIGURATION, &[]),
        ),
        (
            "src/Catalogs/Товары/Товары.mdo",
            mdo("Catalog", CATALOG, &parts),
        ),
        // The name of the file that describes a project.
        (
            "src/CommonModules/Configuration/Configuration.mdo",
            mdo("CommonModule", MODULE, &[]),
        ),
        (
            "src/CommonForms/Общая/Общая.mdo",
            mdo("CommonForm", COMMON_FORM, &[]),
        ),
    ];
    for (path, text) in files {
        put(root, path, &text);
    }
    if let Some(distr) = distr {
        put(root, DISTR, distr);
    }
}

#[test]
fn the_modes_of_an_object() {
    let cases = [
        ("", Rule::Locked),
        (" used=\"true\"", Rule::Locked),
        (" userMode=\"ChangesNotAllowed\"", Rule::Locked),
        (" parentMode=\"ProtectMode\" used=\"true\"", Rule::Locked),
        (ALLOWED, Rule::Editable),
        (CANCELLED, Rule::Removed),
        (" used=\"false\"", Rule::Removed),
        (" userMode=\"ChangesAllowed\" used=\"false\"", Rule::Removed),
    ];
    for (attributes, rule) in cases {
        let parsed = distr::parse(&support("", &[&[(CATALOG, attributes)]]));
        let expected = Support::Rules([(id(CATALOG), rule)].into());
        assert_eq!(parsed, expected, "{attributes}");
    }
}

#[test]
fn the_strictest_of_two_vendors_wins() {
    let text = support(
        " fileState=\"Normal\"",
        &[
            &[(CATALOG, ALLOWED), (FORM, ALLOWED), (MODULE, CANCELLED)],
            &[(CATALOG, USED), (FORM, CANCELLED)],
        ],
    );
    let expected = [
        (id(CATALOG), Rule::Locked),
        (id(FORM), Rule::Editable),
        (id(MODULE), Rule::Removed),
    ];
    assert_eq!(distr::parse(&text), Support::Rules(expected.into()));
}

#[test]
fn a_missing_used_is_read_by_the_vendor() {
    type Vendors<'a> = &'a [&'a [(u32, &'a str)]];
    const EDITED: &str = " userMode=\"ChangesAllowed\"";
    // A vendor that writes the flag, also after the items without it.
    let mixed: &[(u32, &str)] = &[(FORM, ""), (MODULE, EDITED), (CATALOG, USED)];
    // One that never writes it.
    let bare: &[(u32, &str)] = &[(TEMPLATE, ""), (COMMAND, EDITED)];
    let of_mixed = [
        (CATALOG, Rule::Locked),
        (FORM, Rule::Removed),
        (MODULE, Rule::Removed),
    ];
    let of_bare = [(TEMPLATE, Rule::Locked), (COMMAND, Rule::Editable)];
    let cases: [(Vendors, Vec<(u32, Rule)>); 4] = [
        (&[mixed], of_mixed.to_vec()),
        (&[bare], of_bare.to_vec()),
        (&[mixed, bare], [&of_mixed[..], &of_bare[..]].concat()),
        (&[bare, mixed], [&of_mixed[..], &of_bare[..]].concat()),
    ];
    for (vendors, rules) in cases {
        let text = support("", vendors);
        let rules = rules.into_iter().map(|(n, rule)| (id(n), rule));
        let expected = Support::Rules(rules.collect());
        assert_eq!(distr::parse(&text), expected, "{text}");
    }
}

#[test]
fn a_delivery_is_closed_and_no_vendor_is_no_support() {
    let closed = support(DISTRIBUTIVE, &[&[(CATALOG, ALLOWED)]]);
    assert_eq!(distr::parse(&closed), Support::Closed);
    // The terms of a delivery of its own are no lock.
    let own = "<distributives key=\"x\" value=\"ProtectMode\"/></distributionSupport:";
    let own = support("", &[]).replace("</distributionSupport:", own);
    for text in [support("", &[]), support(DISTRIBUTIVE, &[]), own] {
        assert_eq!(distr::parse(&text), Support::Absent, "{text}");
    }
}

#[test]
fn an_unknown_distr_is_not_guessed() {
    let good = support("", &[&[(CATALOG, ALLOWED)]]);
    let deep = format!("{}{}", "<x>".repeat(20), "</x>".repeat(20));
    let broken = [
        String::new(),
        "{6,0,0}".to_owned(),
        good.replace("ChangesAllowed", "Frozen"),
        good.replace("used=\"true\"", "used=\"maybe\""),
        good.replace("version=\"6\"", "version=\"7\""),
        good.replace("DistributionSupport", "Other"),
        good.replace(&uuid(CATALOG), "x"),
        good.replace("<supportLanguages/>", &deep),
        good.replace("<supportLanguages/>", "<supportLanguages>"),
        // What cannot be read may be a lock.
        good.replace(
            "<supportLanguages/>",
            &format!("<items userId={}/>", uuid(FORM)),
        ),
        good.replace("<supportLanguages/>", "<items userId/>"),
        good.replace("<supportLanguages/>", "<<<<<<< HEAD\n<supportLanguages/>"),
        good.replace(" userMode=", " userMode=\"Cancelled\" userMode="),
        good.replace("userMode=\"Changes", "userMode=\"&x;Changes"),
        format!("{good}x"),
        support(" fileState=\"Strange\"", &[]),
        format!("{good}{good}"),
    ];
    for text in broken {
        assert_eq!(distr::parse(&text), Support::Unknown, "{text}");
    }
    for (end, _) in good.char_indices() {
        assert_eq!(distr::parse(&good[..end]), Support::Unknown, "{end}");
    }
}

#[test]
fn a_file_belongs_to_the_nearest_object_with_a_rule() {
    let (_tmp, root) = place();
    let rules: &[(u32, &str)] = &[
        (CONFIGURATION, ALLOWED),
        (CATALOG, USED),
        (FORM, ALLOWED),
        (TEMPLATE, USED),
        (COMMAND, CANCELLED),
        (MODULE, USED),
    ];
    project(&root, Some(&support("", &[rules])));
    let lock = SupportLock::default();
    let catalog: &[&str] = &["src/Catalogs/Товары"];
    let cases: [(&str, &[&str]); 14] = [
        ("src/Catalogs/Товары/Товары.mdo", catalog),
        (MODULE_OF_CATALOG, catalog),
        ("src/Catalogs/Товары/Forms/Форма/Form.form", &[]),
        ("src/Catalogs/Товары/Forms/Форма/Module.bsl", &[]),
        // A new form of a locked catalog.
        ("src/Catalogs/Товары/Forms/Новая/Module.bsl", catalog),
        (
            "src/Catalogs/Товары/Templates/Макет/Template.mxlx",
            &["src/Catalogs/Товары/Templates/Макет"],
        ),
        (
            "src/Catalogs/Товары/Commands/Команда/CommandModule.bsl",
            &[],
        ),
        (
            "src/CommonModules/Configuration/Module.bsl",
            &["src/CommonModules/Configuration"],
        ),
        ("src/CommonForms/Общая/Form.form", &[]),
        ("src/Configuration/Configuration.mdo", &[]),
        ("src/Configuration/ManagedApplicationModule.bsl", &[]),
        (DISTR, &[DISTR]),
        (BIN, &[BIN]),
        (".project", &[]),
    ];
    for (path, expected) in cases {
        assert_eq!(locked(&lock, &root, path), expected, "{path}");
    }
    let state = |path: &str| lock.object(&root.join(path));
    let form = state(&format!("{FORM_DIR}/Form.form"));
    assert_eq!(form, Some(ObjectSupport::Editable));
    let own = state("src/CommonForms/Общая/Общая.mdo");
    assert_eq!(own, Some(ObjectSupport::Own));
}

#[test]
fn a_locked_part_is_asked_about_in_the_mdo() {
    const LANGUAGE: u32 = 21;
    // The attribute, the form, the template and the command of the catalog.
    for part in [20, FORM, TEMPLATE, COMMAND] {
        let (_tmp, root) = place();
        let rules: &[(u32, &str)] = &[
            (CONFIGURATION, ALLOWED),
            (LANGUAGE, USED),
            (CATALOG, ALLOWED),
            (part, USED),
        ];
        project(&root, Some(&support("", &[rules])));
        let languages = [("languages", LANGUAGE, "Русский")];
        let configuration = mdo("Configuration", CONFIGURATION, &languages);
        put(&root, "src/Configuration/Configuration.mdo", &configuration);
        let lock = SupportLock::default();
        let description = root.join("src/Catalogs/Товары/Товары.mdo");
        let checked = lock.check(&root, &[description]);
        let [object] = checked.locked.as_slice() else {
            unreachable!("{part}: {checked:?}")
        };
        assert_eq!(object.name, "src/Catalogs/Товары");
        assert_eq!(object.state, ObjectSupport::PartsLocked);
        assert!(locked(&lock, &root, MODULE_OF_CATALOG).is_empty());
        // Every new object is added there: the languages in it are no reason to ask.
        let of_configuration = locked(&lock, &root, "src/Configuration/Configuration.mdo");
        assert!(of_configuration.is_empty());
    }
}

#[test]
fn the_distr_is_read_before_the_bin() {
    let bin = file(&[vendor(0, &[(0, CATALOG)])]);
    let distr = support("", &[&[(CATALOG, ALLOWED)]]);
    for (distr, expected) in [(None, 1), (Some(distr.as_str()), 0)] {
        let (_tmp, root) = place();
        project(&root, distr);
        put(&root, BIN, &bin);
        let found = locked(&SupportLock::default(), &root, MODULE_OF_CATALOG);
        assert_eq!(found.len(), expected);
    }
}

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
fn a_closed_project_is_locked_with_its_new_objects() {
    let (_tmp, root) = place();
    project(&root, Some(&support(DISTRIBUTIVE, &[&[]])));
    let lock = SupportLock::default();
    for new in ["Новый.mdo", "ObjectModule.bsl"] {
        let path = format!("src/Catalogs/Новый/{new}");
        assert_eq!(locked(&lock, &root, &path), ["src/Configuration"]);
    }
    let checked = lock.check(&root, &[root.join(MODULE_OF_CATALOG)]);
    assert_eq!(checked.locked.len(), 1);
    assert_eq!(checked.locked[0].state, ObjectSupport::Closed);
    lock.agree(&checked.locked);
    assert!(locked(&lock, &root, MODULE_OF_CATALOG).is_empty());
    let form = locked(&lock, &root, &format!("{FORM_DIR}/Module.bsl"));
    assert_eq!(form, [FORM_DIR]);

    // An external processor is no part of it.
    let dir = "src/ExternalDataProcessors/Обработка";
    let external = mdo("ExternalDataProcessor", 30, &[("forms", 31, "Форма")]);
    put(&root, &format!("{dir}/Обработка.mdo"), &external);
    for path in ["Обработка.mdo", "ObjectModule.bsl", "Forms/Форма/Form.form"] {
        let checked = lock.check(&root, &[root.join(dir).join(path)]);
        assert!(checked.locked.is_empty(), "{path}");
        assert!(checked.warnings.is_empty(), "{path}");
    }
}

#[test]
fn a_project_made_among_the_objects_does_not_unlock_them() {
    let (_tmp, root) = place();
    let rules = support("", &[&[(CONFIGURATION, ""), (CATALOG, "")]]);
    project(&root, Some(&rules));
    let lock = SupportLock::default();
    let check = || {
        let found = locked(&lock, &root, MODULE_OF_CATALOG);
        assert_eq!(found, ["src/Catalogs/Товары"]);
        let module = "src/Configuration/SessionModule.bsl";
        assert_eq!(locked(&lock, &root, module), ["src/Configuration"]);
    };
    for inner in ["src/Catalogs", "src/Catalogs/Товары", "src/Configuration"] {
        let inner = root.join(inner).join("Configuration");
        let configuration = mdo("Configuration", 50, &[]);
        put(&inner, "Configuration.mdo", &configuration);
        put(&inner, "Configuration.distr", &support("", &[]));
        check();
    }
    // The same directory as a dump of the Configurator.
    let dump = describing("Configuration", 51);
    put(&root, "src/Configuration.xml", &dump);
    check();
    // Nor does breaking the description of the configuration.
    put(&root, "src/Configuration/Configuration.mdo", "x");
    let found = locked(&lock, &root, MODULE_OF_CATALOG);
    assert_eq!(found, ["src/Catalogs/Товары"]);
}

#[test]
fn no_question_without_support_or_in_an_extension() {
    let (_tmp, root) = place();
    let lock = SupportLock::default();
    let empty = support("", &[]);
    for distr in [None, Some(empty.as_str())] {
        project(&root, distr);
        let checked = lock.check(&root, &[root.join(MODULE_OF_CATALOG)]);
        assert!(checked.locked.is_empty() && checked.warnings.is_empty());
        assert_eq!(lock.object(&root.join(MODULE_OF_CATALOG)), None);
    }
    let rules = support("", &[&[(CATALOG, "")]]);
    project(&root.join("main"), Some(&rules));
    project(&root.join("extension"), None);
    let found = |project: &str| locked(&lock, &root, &format!("{project}/{MODULE_OF_CATALOG}"));
    assert_eq!(found("main"), ["main/src/Catalogs/Товары"]);
    assert!(found("extension").is_empty());
}

#[test]
fn a_problem_of_a_project_is_told_once() {
    let (_tmp, root) = place();
    project(&root, Some("<broken"));
    let lock = SupportLock::default();
    let module = root.join(MODULE_OF_CATALOG);
    let first = lock.check(&root, std::slice::from_ref(&module));
    assert_eq!(first.locked.len(), 1);
    assert_eq!(first.locked[0].state, ObjectSupport::Unknown);
    assert_eq!(first.warnings.len(), 1);
    assert!(first.warnings[0].contains("Configuration.distr"));
    assert!(lock.check(&root, &[module]).warnings.is_empty());
}

#[test]
fn an_object_of_a_project_that_is_not_described_is_asked_about() {
    let (_tmp, root) = place();
    let rules: &[(u32, &str)] = &[(CONFIGURATION, ALLOWED), (CATALOG, USED)];
    project(&root, Some(&support("", &[rules])));
    let unknown = ObjectSupport::Undescribed;
    let new = "src/Catalogs/Новый";
    let description = format!("{new}/Новый.mdo");
    assert!(locked(&SupportLock::default(), &root, &description).is_empty());
    assert_asked(&root, &format!("{new}/ObjectModule.bsl"), new, unknown);
    // The configuration names it.
    let configuration = "src/Configuration/Configuration.mdo";
    let text = mdo("Configuration", CONFIGURATION, &[]);
    let named = "</name><catalogs>Catalog.Новый</catalogs>";
    put(&root, configuration, &text.replacen("</name>", named, 1));
    assert_asked(&root, &description, new, unknown);
    // The description of the configuration itself.
    for broken in [
        "",
        "x",
        &text[..text.len() - 1],
        &text.replace("uuid", "id"),
    ] {
        put(&root, configuration, broken);
        assert_asked(&root, configuration, "src/Configuration", unknown);
    }
    let old = root.join("old.mdo");
    fs::rename(root.join(configuration), old).unwrap();
    for path in [configuration, "src/Configuration/SessionModule.bsl"] {
        assert_asked(&root, path, "src/Configuration", unknown);
    }
}

/// The configuration does not name the catalog, nor the catalog the form whose directory is there.
#[test]
fn an_object_of_a_project_with_files_and_no_description_is_not_new() {
    let (_tmp, root) = place();
    let rules: &[(u32, &str)] = &[
        (CONFIGURATION, ALLOWED),
        (CATALOG, ALLOWED),
        (FORM, USED),
        (COMMON_FORM, ALLOWED),
    ];
    project(&root, Some(&support("", &[rules])));
    let unknown = ObjectSupport::Undescribed;
    let old = "src/Catalogs/Товары/Forms/Старая";
    let form = format!("{old}/Form.form");
    assert!(locked(&SupportLock::default(), &root, &form).is_empty());
    put(&root, &form, "");
    assert_asked(&root, &format!("{old}/Module.bsl"), old, unknown);
    // The directories of a form with settings of its attributes are no objects.
    let settings = "src/CommonForms/Общая/Attributes/Список/ExtInfo/ListSettings.dcss";
    put(&root, settings, "");
    assert!(locked(&SupportLock::default(), &root, settings).is_empty());

    put(&root, MODULE_OF_CATALOG, "");
    let description = "src/Catalogs/Товары/Товары.mdo";
    fs::rename(root.join(description), root.join("old.mdo")).unwrap();
    for path in [description, MODULE_OF_CATALOG] {
        assert_asked(&root, path, "src/Catalogs/Товары", unknown);
    }
}

#[test]
fn a_part_of_a_project_is_found_by_the_file_of_its_owner() {
    const STRAY: u32 = 50;
    let (_tmp, root) = place();
    let rules: &[(u32, &str)] = &[
        (CATALOG, ALLOWED),
        (FORM, USED),
        (TEMPLATE, USED),
        (COMMAND, USED),
        (STRAY, ALLOWED),
    ];
    project(&root, Some(&support("", &[rules])));
    let catalog = "src/Catalogs/Товары/Товары.mdo";
    let good = fs::read_to_string(root.join(catalog)).unwrap();
    let parts = ["Forms/Форма", "Templates/Макет", "Commands/Команда"];
    for part in parts {
        let dir = format!("src/Catalogs/Товары/{part}");
        let module = format!("{dir}/Module.bsl");
        let name = part.rsplit('/').next().unwrap();
        let stray = mdo("Command", STRAY, &[]);
        put(&root, &format!("{dir}/{name}.mdo"), &stray);
        assert_asked(&root, &module, &dir, ObjectSupport::Locked);
        // The file of the owner is cut before the part, or has a mark of a conflict there.
        let at = good.find("<forms").unwrap();
        let unknown = ObjectSupport::Undescribed;
        for broken in [
            good[..at].to_owned(),
            format!("{}<<<<<<< HEAD\n{}", &good[..at], &good[at..]),
        ] {
            put(&root, catalog, &broken);
            assert_asked(&root, &module, &dir, unknown);
            assert_asked(&root, catalog, "src/Catalogs/Товары", unknown);
        }
        // The same name written in another way.
        let (composed, decomposed) = ("Мойка", "Мои\u{306}ка");
        let renamed = good.replace(&format!("<name>{name}<"), &format!("<name>{composed}<"));
        put(&root, catalog, &renamed);
        let dir = dir.replace(name, decomposed);
        let module = format!("{dir}/Module.bsl");
        assert_asked(&root, &module, &dir, ObjectSupport::Locked);
        put(&root, catalog, &good);
    }
    // Files of a form that are in deeper directories are the form's.
    let deep = "src/Catalogs/Товары/Forms/Форма/Attributes/Список/ExtInfo/ListSettings.dcss";
    let form = "src/Catalogs/Товары/Forms/Форма";
    assert_asked(&root, deep, form, ObjectSupport::Locked);
}

/// One directory with the support files of both formats: each of them has a say.
#[test]
fn a_support_file_left_from_the_other_format_unlocks_nothing() {
    let editable = file(&[vendor(1, &[(1, CATALOG), (1, FORM), (1, MODULE)])]);
    let locks = file(&[vendor(1, &[(1, CATALOG), (0, MODULE)])]);
    let rules: &[(u32, &str)] = &[
        (CONFIGURATION, ALLOWED),
        (CATALOG, USED),
        (FORM, USED),
        (MODULE, ALLOWED),
    ];
    let of_catalog = ["Товары.mdo", "ObjectModule.bsl", "Help/ru.html"];
    let module = "src/CommonModules/Configuration/Module.bsl";
    let of_module = "src/CommonModules/Configuration";
    for left in [editable.as_str(), locks.as_str(), "x"] {
        let (_tmp, root) = place();
        project(&root, Some(&support("", &[rules])));
        put(&root, "src/Ext/ParentConfigurations.bin", left);
        // A description of the other format, which could take the project for its dump.
        put(
            &root,
            "src/Configuration.xml",
            &describing("Configuration", CONFIGURATION),
        );
        let locked_as = ObjectSupport::Locked;
        for name in of_catalog {
            let path = format!("src/Catalogs/Товары/{name}");
            assert_asked(&root, &path, "src/Catalogs/Товары", locked_as);
        }
        let form = format!("{FORM_DIR}/Module.bsl");
        assert_asked(&root, &form, FORM_DIR, locked_as);
        assert_asked(&root, DISTR, DISTR, ObjectSupport::SupportFile);
        let state = SupportLock::default().object(&root.join(MODULE_OF_CATALOG));
        assert_eq!(state, Some(locked_as));
        // Editable by the file of the project alone.
        if left == editable {
            assert!(locked(&SupportLock::default(), &root, module).is_empty());
        } else if left == locks {
            assert_asked(&root, module, of_module, locked_as);
        } else {
            assert_asked(&root, module, of_module, ObjectSupport::Unknown);
        }
        let lock = SupportLock::default();
        let files = [root.join(module)];
        let warnings = lock.check(&root, &files).warnings;
        let of_two = warnings
            .iter()
            .filter(|text| text.contains("двух форматов"));
        assert_eq!(of_two.count(), 1, "{warnings:?}");
        assert!(lock.check(&root, &files).warnings.is_empty());
    }

    // The other way round: a dump of the Configurator with a file of a project.
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, &[(0, CATALOG)])])));
    let all: &[(u32, &str)] = &[(CONFIGURATION, ALLOWED), (CATALOG, ALLOWED)];
    let left = support("", &[all]);
    put(&root, "Configuration/Configuration.distr", &left);
    for path in [
        "Catalogs/Товары.xml",
        "Catalogs/Товары/Ext/ObjectModule.bsl",
    ] {
        assert_asked(&root, path, "Catalogs/Товары", ObjectSupport::Locked);
    }
}

/// The directory of the project is called like one of a dump that is the root of the repository.
#[test]
fn a_project_among_the_directories_of_a_dump_keeps_its_locks() {
    let (_tmp, root) = place();
    dump(&root, Some(&file(&[vendor(1, &[(1, CATALOG)])])));
    let rules: &[(u32, &str)] = &[(CONFIGURATION, ALLOWED), (CATALOG, USED), (MODULE, ALLOWED)];
    project(&root.join("Tasks/edt"), Some(&support("", &[rules])));
    let module = format!("Tasks/edt/{MODULE_OF_CATALOG}");
    let name = "Tasks/edt/src/Catalogs/Товары";
    assert_asked(&root, &module, name, ObjectSupport::Locked);
    let free = "Tasks/edt/src/CommonModules/Configuration/Module.bsl";
    let checked = SupportLock::default().check(&root, &[root.join(free)]);
    assert!(checked.locked.is_empty() && checked.warnings.is_empty());
}

#[test]
fn a_vendor_without_objects_is_not_understood() {
    let good = support("", &[&[(CATALOG, USED)]]);
    for text in [
        support("", &[&[]]),
        support("", &[&[(CATALOG, USED)], &[]]),
        good.replace("<items ", "<objects "),
        good.replace(" userId=", " id="),
    ] {
        assert_eq!(distr::parse(&text), Support::Unknown, "{text}");
    }
    let closed = support(DISTRIBUTIVE, &[&[]]);
    assert_eq!(distr::parse(&closed), Support::Closed);
}

#[test]
fn a_distr_that_cannot_be_opened_is_not_a_missing_one() {
    let (_tmp, root) = place();
    project(&root, None);
    fs::create_dir_all(root.join(DISTR)).unwrap();
    let name = "src/Catalogs/Товары";
    assert_asked(&root, MODULE_OF_CATALOG, name, ObjectSupport::Unknown);
    #[cfg(unix)]
    {
        let (_tmp, root) = place();
        project(&root, None);
        std::os::unix::fs::symlink("nowhere", root.join(DISTR)).unwrap();
        assert_asked(&root, MODULE_OF_CATALOG, name, ObjectSupport::Unknown);
    }
}

#[test]
fn the_status_covers_a_project() {
    let (_tmp, root) = place();
    let line = || {
        let detected = crate::onec::detect(&root);
        SupportLock::default().status(&root, detected.detection.roots())
    };
    project(&root, None);
    assert_eq!(line(), ["конфигурация не на поддержке"]);
    let rules = support("", &[&[(CATALOG, USED), (FORM, USED), (MODULE, CANCELLED)]]);
    put(&root, DISTR, &rules);
    let expected =
        "на замке: 2, редактируется: 0, снято с поддержки: 1 (вместе с реквизитами и формами)";
    assert_eq!(line(), [expected]);
}

#[test]
fn a_nested_subsystem_has_its_own_lock() {
    const OUTER: u32 = 40;
    const INNER: u32 = 41;
    let (_tmp, root) = place();
    let rules: &[(u32, &str)] = &[(OUTER, ALLOWED), (INNER, USED)];
    project(&root, Some(&support("", &[rules])));
    let outer = "src/Subsystems/Внешняя";
    let inner = format!("{outer}/Subsystems/Внутренняя");
    let described = mdo("Subsystem", OUTER, &[]);
    put(&root, &format!("{outer}/Внешняя.mdo"), &described);
    let described = mdo("Subsystem", INNER, &[]);
    put(&root, &format!("{inner}/Внутренняя.mdo"), &described);
    let lock = SupportLock::default();
    assert!(locked(&lock, &root, &format!("{outer}/Внешняя.mdo")).is_empty());
    for file in ["Внутренняя.mdo", "CommandInterface.cmi"] {
        let path = format!("{inner}/{file}");
        assert_eq!(locked(&lock, &root, &path), [inner.as_str()], "{path}");
    }
}

#[test]
fn a_project_and_a_dump_side_by_side_are_told_apart() {
    let (_tmp, root) = place();
    let rules = support("", &[&[(CATALOG, USED)]]);
    project(&root.join("edt"), Some(&rules));
    dump(&root.join("cf"), Some(&file(&[vendor(0, &[(0, CATALOG)])])));
    let lock = SupportLock::default();
    let of_project = root.join("edt").join(MODULE_OF_CATALOG);
    let of_dump = root.join("cf/Catalogs/Товары/Ext/ObjectModule.bsl");
    let first = lock.check(&root, std::slice::from_ref(&of_project));
    let names: Vec<&str> = first.locked.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["edt/src/Catalogs/Товары"]);
    lock.agree(&first.locked);
    // The yes for the project is not for the dump with the same uuid.
    let second = lock.check(&root, &[of_project, of_dump]);
    let names: Vec<&str> = second.locked.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["cf/Catalogs/Товары"]);
}

#[test]
fn a_delivery_of_its_own_is_asked_about_only_with_a_vendor() {
    const SELF: &str = " storeMode=\"Self\"";
    let (_tmp, root) = place();
    let lock = SupportLock::default();
    let module = root.join(MODULE_OF_CATALOG);
    project(&root, Some(&support(SELF, &[])));
    let checked = lock.check(&root, std::slice::from_ref(&module));
    assert!(checked.locked.is_empty() && checked.warnings.is_empty());
    assert_eq!(lock.object(&module), None);
    project(&root, Some(&support(SELF, &[&[(CATALOG, USED)]])));
    let found = locked(&lock, &root, MODULE_OF_CATALOG);
    assert_eq!(found, ["src/Catalogs/Товары"]);
}
