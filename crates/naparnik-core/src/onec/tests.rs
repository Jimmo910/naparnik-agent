use std::fs;
use std::path::{Path, PathBuf};

use super::*;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../naparnik-testkit/fixtures/onec")
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

fn roots_of(report: &DetectionReport) -> Vec<OnecRoot> {
    match &report.detection {
        Detection::Roots(roots) => roots.clone(),
        other => panic!("no roots: {other:?}"),
    }
}

#[test]
fn configurator_dump_is_a_configuration() {
    let report = detect(&fixtures().join("configurator"));
    assert!(!report.truncated);
    assert_eq!(
        roots_of(&report),
        vec![OnecRoot {
            kind: RootKind::Configuration,
            format: DumpFormat::Configurator,
            path: PathBuf::new(),
            descriptor: PathBuf::from("Configuration.xml"),
            name: "ДемоКонфигурация".into(),
            synonym: Some("Демонстрационная конфигурация".into()),
            compatibility_mode: Some("8.3.24".into()),
            platform_version: None,
        }]
    );
}

#[test]
fn edt_project_is_the_same_configuration() {
    let report = detect(&fixtures().join("edt"));
    let root = PathBuf::from("DemoConfig");
    assert_eq!(
        roots_of(&report),
        vec![OnecRoot {
            kind: RootKind::Configuration,
            format: DumpFormat::Edt,
            path: root.clone(),
            descriptor: root.join("src/Configuration/Configuration.mdo"),
            name: "ДемоКонфигурация".into(),
            synonym: Some("Демонстрационная конфигурация".into()),
            compatibility_mode: Some("8.3.24".into()),
            platform_version: Some("8.3.24".into()),
        }]
    );
    assert_eq!(roots_of(&report)[0].source_dir(), root.join("src"));
}

#[test]
fn extension_dump_is_an_extension() {
    let roots = roots_of(&detect(&fixtures().join("extension")));
    assert_eq!(roots.len(), 1);
    assert_eq!(
        (roots[0].kind, roots[0].format, roots[0].name.as_str()),
        (RootKind::Extension, DumpFormat::Configurator, "Расширение1")
    );
    assert_eq!(roots[0].synonym.as_deref(), Some("Доработки заказа"));
}

#[test]
fn external_processor_dump_is_found_by_its_xml_next_to_its_directory() {
    let roots = roots_of(&detect(&fixtures().join("external")));
    assert_eq!(
        roots,
        vec![OnecRoot {
            kind: RootKind::ExternalDataProcessor,
            format: DumpFormat::Configurator,
            path: PathBuf::new(),
            descriptor: PathBuf::from("ЗагрузкаЦен.xml"),
            name: "ЗагрузкаЦен".into(),
            synonym: Some("Загрузка цен из файла".into()),
            compatibility_mode: None,
            platform_version: None,
        }]
    );
    assert_eq!(roots[0].source_dir(), PathBuf::from("ЗагрузкаЦен"));
}

#[test]
fn bsl_files_without_metadata_and_no_1c_at_all() {
    let report = detect(&fixtures().join("bsl-only"));
    assert_eq!(
        report.detection,
        Detection::BslOnly(PathBuf::from("scripts").join("Обработка.bsl"))
    );
    assert_eq!(
        programming_language(&report.detection, None),
        DEFAULT_PROGRAMMING_LANGUAGE,
        "only roots switch the language"
    );

    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir_all(tmp.path().join("src")).unwrap();
    fs::write(tmp.path().join("src/main.rs"), "fn main() {}").unwrap();
    fs::write(tmp.path().join("Cargo.xml"), "<x/>").unwrap();
    let report = detect(tmp.path());
    assert_eq!(report.detection, Detection::None);
    assert_eq!(report.lines(), vec!["проект 1С не найден".to_owned()]);
}

/// A repository with a configuration, an extension and an external processor at different
/// depths, plus a non-1C Eclipse project and a broken `Configuration.xml`.
#[test]
fn several_roots_in_one_project_breadth_first() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    copy_dir(&fixtures().join("configurator"), &root.join("src/cf"));
    copy_dir(
        &fixtures().join("extension"),
        &root.join("src/cfe/Расширение1"),
    );
    copy_dir(&fixtures().join("external"), &root.join("epf"));
    copy_dir(&fixtures().join("edt/DemoConfig"), &root.join("edt"));
    fs::create_dir_all(root.join("java")).unwrap();
    fs::write(
        root.join("java/.project"),
        "<projectDescription><natures><nature>org.eclipse.jdt.core.javanature</nature></natures></projectDescription>",
    )
    .unwrap();
    fs::create_dir_all(root.join("broken")).unwrap();
    fs::write(
        root.join("broken/Configuration.xml"),
        "<MetaDataObject><Conf",
    )
    .unwrap();

    let roots = roots_of(&detect(root));
    // Unrelated XML above the dumps must not stop the walk.
    fs::write(root.join("Configuration.xml"), "<settings/>").unwrap();
    assert_eq!(roots_of(&detect(root)), roots);
    fs::write(root.join("src.xml"), "<x/>").unwrap();
    assert_eq!(roots_of(&detect(root)), roots);
    let got: Vec<(RootKind, DumpFormat, String)> = roots
        .iter()
        .map(|r| (r.kind, r.format, display_path(&r.path)))
        .collect();
    assert_eq!(
        got,
        vec![
            (RootKind::Configuration, DumpFormat::Edt, "edt".into()),
            (
                RootKind::ExternalDataProcessor,
                DumpFormat::Configurator,
                "epf".into()
            ),
            (
                RootKind::Configuration,
                DumpFormat::Configurator,
                "src/cf".into()
            ),
            (
                RootKind::Extension,
                DumpFormat::Configurator,
                "src/cfe/Расширение1".into()
            ),
        ]
    );
}

/// A file system of endless width and depth: every directory has `width` subdirectories and a
/// `Configuration.xml` exists only at `config_at`. Counts what the probe asks for.
struct WideFs {
    width: usize,
    config_at: PathBuf,
    dir_reads: usize,
    entries_given: usize,
    file_reads: usize,
}

impl ProbeFs for WideFs {
    fn read_dir(&mut self, dir: &Path, max: usize) -> std::io::Result<Vec<ProbeEntry>> {
        self.dir_reads += 1;
        let mut entries: Vec<ProbeEntry> = (0..self.width)
            .map(|i| ProbeEntry {
                name: format!("d{i:04}"),
                is_dir: true,
            })
            .collect();
        if dir == self.config_at {
            entries.push(ProbeEntry {
                name: "Configuration.xml".into(),
                is_dir: false,
            });
        }
        entries.truncate(max);
        self.entries_given += entries.len();
        Ok(entries)
    }

    fn read_head(&mut self, file: &Path, _max: usize) -> std::io::Result<Vec<u8>> {
        self.file_reads += 1;
        let configurator = fixtures().join("configurator/Configuration.xml");
        assert_eq!(file, self.config_at.join("Configuration.xml"));
        fs::read(configurator)
    }
}

#[test]
fn a_wide_tree_is_read_within_the_limits() {
    let limits = ProbeLimits::default();
    let mut wide = WideFs {
        width: 1000,
        config_at: PathBuf::from("d0000/d0000/d0000/d0000"),
        dir_reads: 0,
        entries_given: 0,
        file_reads: 0,
    };
    let listing = probe(&mut wide, &limits);
    assert!(listing.truncated);
    assert!(wide.dir_reads <= limits.max_dirs, "{}", wide.dir_reads);
    assert!(
        wide.entries_given <= limits.max_entries,
        "{}",
        wide.entries_given
    );
    assert!(wide.dir_reads >= 2, "{}", wide.dir_reads);
    assert_eq!(classify(&listing), Detection::None);

    // Narrow enough to reach level 3: the root there is found; level 4 is never listed.
    for (config_at, found) in [
        ("d0000/d0001/d0002", true),
        ("d0000/d0000/d0000/d0000", false),
    ] {
        let mut narrow = WideFs {
            width: 3,
            config_at: PathBuf::from(config_at),
            dir_reads: 0,
            entries_given: 0,
            file_reads: 0,
        };
        let listing = probe(&mut narrow, &limits);
        assert_eq!(classify(&listing).has_roots(), found, "{config_at}");
        assert_eq!(narrow.file_reads, usize::from(found));
        // 1 + 3 + 9 + 27 directories at levels 0..=3, minus the root's own subtree when found.
        assert!(narrow.dir_reads <= 40, "{}", narrow.dir_reads);
        assert!(!listing.truncated);
    }
}

#[test]
fn only_a_known_non_metadata_root_opens_the_subdirectory() {
    let tmp = tempfile::tempdir().unwrap();
    for (name, xml) in [("empty", ""), ("broken", "<"), ("other", "<settings/>")] {
        fs::create_dir(tmp.path().join(name)).unwrap();
        fs::write(tmp.path().join(format!("{name}.xml")), xml).unwrap();
    }
    #[cfg(unix)]
    {
        fs::create_dir(tmp.path().join("missing")).unwrap();
        std::os::unix::fs::symlink("absent", tmp.path().join("missing.xml")).unwrap();
    }
    let listing = probe(&mut RealFs::new(tmp.path()), &ProbeLimits::default());
    assert_eq!(listing.files.len(), 3);
    assert_eq!(listing.dirs.len(), 2);
    assert_eq!(listing.dirs[1].path, Path::new("other"));
}

#[test]
fn the_probe_stops_at_the_file_budget() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 0..40 {
        fs::create_dir_all(tmp.path().join(format!("Обработка{i}"))).unwrap();
        fs::write(
            tmp.path().join(format!("Обработка{i}.xml")),
            "<MetaDataObject><Catalog/></MetaDataObject>",
        )
        .unwrap();
    }
    let mut real = RealFs::new(tmp.path());
    let limits = ProbeLimits::default();
    let listing = probe(&mut real, &limits);
    assert_eq!(listing.files.len(), limits.max_files);
    assert!(listing.truncated);
    // The object directories next to the XML files are not descended into.
    assert_eq!(listing.dirs.len(), 1);
}

/// One wide directory (6000 files) next to the dump does not spend the whole entry budget.
#[test]
fn a_wide_sibling_directory_does_not_hide_the_root() {
    let tmp = tempfile::tempdir().unwrap();
    let assets = tmp.path().join("repo/assets");
    fs::create_dir_all(&assets).unwrap();
    for i in 0..6000 {
        fs::write(assets.join(format!("a{i:04}.png")), "").unwrap();
    }
    copy_dir(
        &fixtures().join("configurator"),
        &tmp.path().join("repo/src/cf"),
    );
    let report = detect(tmp.path());
    let roots = roots_of(&report);
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].path, Path::new("repo/src/cf"));
    // Not every entry of `assets` was read.
    assert!(report.truncated);
}

/// An EDT project of another nature (external processors) is not a root: it is descended into,
/// and its `.bsl` files are still reported.
#[test]
fn an_edt_project_of_another_nature_keeps_the_bsl_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join(".project"),
        "<projectDescription><natures>\
         <nature>com._1c.g5.v8.dt.core.V8ExternalObjectsNature</nature>\
         </natures></projectDescription>",
    )
    .unwrap();
    let module = tmp.path().join("src/ExternalDataProcessors/Загрузка");
    fs::create_dir_all(&module).unwrap();
    fs::write(
        module.join("ObjectModule.bsl"),
        "Процедура А()\nКонецПроцедуры\n",
    )
    .unwrap();
    let report = detect(tmp.path());
    assert_eq!(
        report.detection,
        Detection::BslOnly(PathBuf::from(
            "src/ExternalDataProcessors/Загрузка/ObjectModule.bsl"
        ))
    );
    assert_eq!(
        report.lines()[0],
        format!(
            "{} src/ExternalDataProcessors/Загрузка/ObjectModule.bsl",
            text::ONEC_BSL_ONLY
        )
    );
}

/// A descriptor that is a symbolic link to a file outside the project is not read.
#[cfg(unix)]
#[test]
fn files_linked_from_outside_the_project_are_not_read() {
    let outside = tempfile::tempdir().unwrap();
    copy_dir(&fixtures().join("configurator"), outside.path());
    let project = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("Configuration.xml"),
        project.path().join("Configuration.xml"),
    )
    .unwrap();
    let mut real = RealFs::new(project.path());
    assert!(
        real.read_head(Path::new("Configuration.xml"), 1024)
            .is_err()
    );
    assert_eq!(detect(project.path()).detection, Detection::None);
    // A link that stays inside the project is read.
    let inside = tempfile::tempdir().unwrap();
    fs::create_dir_all(inside.path().join("store")).unwrap();
    fs::copy(
        outside.path().join("Configuration.xml"),
        inside.path().join("store/configuration.txt"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        inside.path().join("store/configuration.txt"),
        inside.path().join("Configuration.xml"),
    )
    .unwrap();
    assert!(detect(inside.path()).detection.has_roots());
}

#[test]
fn broken_and_foreign_files_give_no_root() {
    let listing = |path: &str, head: &str| Listing {
        dirs: Vec::new(),
        files: vec![ListedFile {
            path: PathBuf::from(path),
            head: head.as_bytes().to_vec(),
        }],
        truncated: false,
    };
    for (path, head) in [
        ("Configuration.xml", ""),
        ("Configuration.xml", "<<<not xml"),
        ("Configuration.xml", "<Other><Configuration/></Other>"),
        (
            "Configuration.xml",
            "<MetaDataObject><Catalog><Properties><Name>X</Name></Properties></Catalog></MetaDataObject>",
        ),
        (
            "Отчёт.xml",
            "<MetaDataObject><Configuration/></MetaDataObject>",
        ),
        (
            ".project",
            "<projectDescription><natures><nature>com._1c.g5.v8.dt.core.V8ConfigurationNature</nature></natures></projectDescription>",
        ),
    ] {
        assert_eq!(
            classify(&listing(path, head)),
            Detection::None,
            "{path}: {head}"
        );
    }
    // An external report and a head cut in the middle of the properties.
    let report = "\u{feff}<MetaDataObject xmlns=\"http://v8.1c.ru/8.3/MDClasses\"><ExternalReport uuid=\"1\">\
                  <Properties><Name>Остатки</Name><Synonym><v8:item><v8:lang>en</v8:lang>\
                  <v8:content>Stock</v8:content></v8:item><v8:item><v8:lang>ru</v8:lang>\
                  <v8:content>Остатки &amp; обороты</v8:content></v8:item></Synonym><Comm";
    let Detection::Roots(roots) = classify(&listing("Остатки.xml", report)) else {
        panic!("no root");
    };
    assert_eq!(roots[0].kind, RootKind::ExternalReport);
    assert_eq!(roots[0].synonym.as_deref(), Some("Остатки & обороты"));
}

#[test]
fn compatibility_values_are_normalised() {
    assert_eq!(compatibility("Version8_3_24"), "8.3.24");
    assert_eq!(compatibility("8.3.24"), "8.3.24");
    assert_eq!(compatibility("DontUse"), "DontUse");
    assert_eq!(compatibility("VersionX"), "VersionX");
}

fn root(kind: RootKind, format: DumpFormat, path: &str, name: &str) -> OnecRoot {
    OnecRoot {
        kind,
        format,
        path: PathBuf::from(path),
        descriptor: PathBuf::from(path).join("Configuration.xml"),
        name: name.into(),
        synonym: None,
        compatibility_mode: None,
        platform_version: None,
    }
}

#[test]
fn preamble_section_snapshot() {
    let roots = roots_of(&detect(&fixtures().join("configurator")));
    let mut ext = root(
        RootKind::Extension,
        DumpFormat::Edt,
        "ext/Расширение1",
        "Расширение1",
    );
    ext.platform_version = Some("8.3.25".into());
    let all = [roots[0].clone(), ext];
    assert_eq!(
        preamble_section(&all).unwrap(),
        "1C:Enterprise project. Found:
- Configuration \"ДемоКонфигурация\" (\"Демонстрационная конфигурация\"), Configurator dump, directory ., compatibility 8.3.24
- Extension \"Расширение1\", EDT project, directory ext/Расширение1, platform 8.3.25
Rules for 1C:
- Write BSL code with Russian keywords, in the style of the module being changed.
- Do not change uuid values or the generated XML/MDO structure by hand unless asked.
- Change an object locked by vendor support through a configuration extension, not in place.
- Keep the file encoding and BOM.
- After changing BSL code, check the changed procedure with the server syntax check.
- For questions about the platform and the standard library, search ITS instead of guessing.
- Find metadata objects with the 1C tools (metadata_list, metadata_object, bsl_outline, form_outline) if they are available, not by reading the whole dump."
    );
    assert_eq!(preamble_section(&[]), None);
}

#[test]
fn preamble_section_stays_under_the_cap_with_many_long_roots() {
    let long = "Ж".repeat(500);
    let roots: Vec<OnecRoot> = (0..30)
        .map(|i| {
            let mut r = root(
                RootKind::Configuration,
                DumpFormat::Configurator,
                &format!("{long}/{i}"),
                &format!("{long}{i}\n\u{1b}[2J"),
            );
            r.synonym = Some(long.clone());
            r
        })
        .collect();
    let section = preamble_section(&roots).unwrap();
    assert!(section.chars().count() < PREAMBLE_MAX_CHARS, "{section}");
    assert!(section.contains("- … and "), "{section}");
    assert!(!section.contains('\u{1b}'), "{section}");
    let listed = section
        .lines()
        .filter(|l| l.starts_with("- Configuration"))
        .count();
    assert!((1..30).contains(&listed), "{section}");
    assert!(
        section.contains(&format!("- … and {} more", 30 - listed)),
        "{section}"
    );
}

#[test]
fn language_follows_the_roots() {
    let found = detect(&fixtures().join("configurator")).detection;
    // An explicit value wins, also in a 1C project.
    assert_eq!(programming_language(&found, Some("python")), "python");
    assert_eq!(
        programming_language(&Detection::None, Some("python")),
        "python"
    );
    // Not set: "1c" for a 1C root, otherwise the built-in default.
    assert_eq!(programming_language(&found, None), PROGRAMMING_LANGUAGE);
    assert_eq!(
        programming_language(&Detection::None, None),
        DEFAULT_PROGRAMMING_LANGUAGE
    );
}

#[test]
fn status_lines_describe_each_case() {
    let report = detect(&fixtures().join("external"));
    assert_eq!(
        report.lines(),
        vec![
            "Внешняя обработка \"ЗагрузкаЦен\" (\"Загрузка цен из файла\"), выгрузка Конфигуратора, файл ЗагрузкаЦен.xml"
                .to_owned()
        ]
    );
    let report = DetectionReport {
        detection: Detection::BslOnly(PathBuf::from("a/b.bsl")),
        truncated: true,
    };
    assert_eq!(
        report.lines(),
        vec![
            "проект 1С не найден, есть файлы .bsl, например a/b.bsl (поиск ограничен: просмотрены не все каталоги)"
                .to_owned()
        ]
    );
}

#[test]
fn xml_scan_reports_paths_texts_and_errors() {
    let mut seen = Vec::new();
    let result = xml::scan(
        "\u{feff}<a:Root x:k=\"v &amp; w\"><b>1 &lt; 2&#33;</b><c/></a:Root>",
        |node| {
            match node {
                xml::XmlNode::Start { path, attributes } => {
                    seen.push(format!("+{} {attributes:?}", path.join("/")));
                }
                xml::XmlNode::End { path, text } => {
                    seen.push(format!("-{} {text}", path.join("/")))
                }
            }
            ControlFlow::Continue(())
        },
    );
    assert_eq!(result, Ok(()));
    assert_eq!(
        seen,
        vec![
            "+Root [(\"k\", \"v & w\")]",
            "+Root/b []",
            "-Root/b 1 < 2!",
            "+Root/c []",
            "-Root/c ",
            "-Root ",
        ]
    );
    assert!(xml::scan("<a><b></a>", |_| ControlFlow::Continue(())).is_err());
    // A DOCTYPE with an entity is not expanded.
    let mut text = String::new();
    let _ = xml::scan("<!DOCTYPE a [<!ENTITY x \"BOOM\">]><a>&x;</a>", |node| {
        if let xml::XmlNode::End { text: t, .. } = node {
            text.push_str(t);
        }
        ControlFlow::Continue(())
    });
    assert!(!text.contains("BOOM"), "{text}");
}

#[test]
fn a_strict_xml_scan_overlooks_nothing() {
    let strict = |text: &str| xml::scan_strict(text, |_| ControlFlow::Continue(()));
    for good in [
        "\u{feff}<?xml version=\"1.0\"?>\n<!-- x -->\n<a b=\"1 &amp; 2\"><c/>&lt;<![CDATA[<]]></a>\r\n",
        "<a/>",
    ] {
        assert_eq!(strict(good), Ok(()), "{good}");
    }
    // The other walk lets these pass.
    for bad in [
        "",
        "x",
        "<a>",
        "<a><b></b>",
        "<a/><b/>",
        "<a/>x",
        "x<a/>",
        "<a b/>",
        "<a b=c/>",
        "<a b=\"1\" b=\"2\"/>",
        "<a b=\"&x;\"/>",
        "<a>&x;</a>",
    ] {
        assert!(strict(bad).is_err(), "{bad}");
        assert!(xml::scan(bad, |_| ControlFlow::Continue(())).is_ok());
    }
}
