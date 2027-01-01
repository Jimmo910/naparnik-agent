#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The 1C tools (`bsl_outline`, `metadata_list`, `metadata_object`) on the 1C fixtures;
//! `form_outline` has its own tests in `form_outline.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use naparnik_api::OutgoingMessage;
use naparnik_core::onec::{self, OnecRoot};
use naparnik_core::protocol::Risk;
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutcome, ToolOutput, ToolRegistry};
use naparnik_testkit::fixtures::onec_fixtures;
use naparnik_tools::onec::metadata::Node;
use naparnik_tools::onec::{BslOutline, MetadataList, MetadataObject, kinds, read_object};
use serde_json::{Value, json};

/// A context rooted at `root` (canonical) and the 1C roots detected there.
fn project(root: &Path) -> (ToolContext, Vec<OnecRoot>) {
    let root = fs::canonicalize(root).unwrap();
    let roots = onec::detect(&root).detection.roots().to_vec();
    (ToolContext::new(root.clone(), root), roots)
}

fn configurator() -> (ToolContext, Vec<OnecRoot>) {
    project(&onec_fixtures().join("configurator"))
}

fn edt() -> (ToolContext, Vec<OnecRoot>) {
    project(&onec_fixtures().join("edt"))
}

async fn run(tool: &dyn Tool, ctx: &ToolContext, args: Value) -> ToolOutput {
    tool.run(args, ctx).await
}

async fn ok(tool: &dyn Tool, ctx: &ToolContext, args: Value) -> String {
    let out = run(tool, ctx, args.clone()).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{args}: {}", out.text);
    out.text
}

/// The object lines of a `metadata_list` result (root headers and blank lines dropped).
fn object_lines(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.is_empty() && !l.ends_with(':'))
        .map(str::to_owned)
        .collect()
}

/// A node as a format-independent list of lines.
fn normal(node: &Node, indent: &str, out: &mut Vec<String>) {
    out.push(format!(
        "{indent}{:?} {} {:?} {:?} {:?} {}",
        node.category,
        node.name,
        node.synonym,
        node.comment,
        node.belonging,
        node.type_desc.describe()
    ));
    for child in &node.children {
        normal(child, &format!("{indent}  "), out);
    }
}

fn logical(roots: &[OnecRoot], ctx: &ToolContext, full: &str) -> Vec<String> {
    let (kind, name) = full.split_once('.').unwrap();
    let kind = kinds::find(kind).unwrap();
    let mut out = Vec::new();
    for root in roots {
        if let Some(found) = read_object(root, kind, name, ctx).unwrap() {
            normal(&found.node, "", &mut out);
            out.extend(found.modules.iter().map(|(what, _)| what.clone()));
        }
    }
    out
}

#[tokio::test]
async fn metadata_list_is_the_same_in_both_formats() {
    let (cctx, croots) = configurator();
    let (ectx, eroots) = edt();
    assert_eq!(croots.len(), 1);
    assert_eq!(eroots.len(), 1);
    let clist = MetadataList::new(croots);
    let elist = MetadataList::new(eroots);
    for args in [
        json!({}),
        json!({"kind": "Справочник"}),
        json!({"kind": "catalog"}),
        json!({"pattern": "КЛИЕНТ"}),
        json!({"pattern": "услуг"}),
        json!({"kind": "Document", "pattern": "заказ"}),
        json!({"kind": "Язык"}),
        json!({"kind": "Роль"}),
        json!({"pattern": "права"}),
    ] {
        let c = ok(&clist, &cctx, args.clone()).await;
        let e = ok(&elist, &ectx, args.clone()).await;
        assert_eq!(object_lines(&c), object_lines(&e), "{args}");
    }
    let all = ok(&clist, &cctx, json!({})).await;
    assert_eq!(
        object_lines(&all),
        [
            "ОбщийМодуль.ОбщегоНазначенияСервер \"Общего назначения (сервер)\"",
            "Роль.Администратор \"Полные права\"",
            "Язык.Русский",
            "Язык.Английский",
            "Справочник.Контрагенты",
            "Справочник.Номенклатура",
            "Документ.ЗаказКлиента \"Заказ клиента\"",
        ]
    );
    assert!(
        all.starts_with("Configuration \"ДемоКонфигурация\""),
        "{all}"
    );
    let catalogs = ok(&clist, &cctx, json!({"kind": "Catalog"})).await;
    assert_eq!(
        object_lines(&catalogs),
        ["Справочник.Контрагенты", "Справочник.Номенклатура"]
    );
    // The synonym is searched too: "Заказ клиента" has "клиента".
    let by_synonym = ok(&clist, &cctx, json!({"pattern": "КАЗ КЛ"})).await;
    assert_eq!(
        object_lines(&by_synonym),
        ["Документ.ЗаказКлиента \"Заказ клиента\""]
    );
    assert_eq!(
        ok(&clist, &cctx, json!({"pattern": "нет такого"})).await,
        "nothing found"
    );
    let bad = run(&clist, &cctx, json!({"kind": "Нечто"})).await;
    assert_eq!(bad.status, ToolOutcome::Error);
    assert!(
        bad.text.contains("unknown metadata object kind"),
        "{}",
        bad.text
    );
}

fn write_edt(root: &Path, configuration: &str) {
    fs::copy(
        onec_fixtures().join("edt/DemoConfig/.project"),
        root.join(".project"),
    )
    .unwrap();
    fs::create_dir_all(root.join("src/Configuration")).unwrap();
    fs::write(
        root.join("src/Configuration/Configuration.mdo"),
        configuration,
    )
    .unwrap();
}

#[tokio::test]
async fn metadata_list_reads_properties_past_the_first_16_kib() {
    let gap = "\n ".repeat(9000);
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("Catalogs")).unwrap();
    fs::write(
        dir.path().join("Configuration.xml"),
        "<MetaDataObject><Configuration><ChildObjects><Catalog>Лист</Catalog>\
         </ChildObjects></Configuration></MetaDataObject>",
    )
    .unwrap();
    fs::write(
        dir.path().join("Catalogs/Лист.xml"),
        format!(
            "<MetaDataObject><Catalog><Properties><Name>Лист</Name>{gap}\
             <Synonym><item><lang>ru</lang><content>Цветная бумага</content></item></Synonym>\
             </Properties></Catalog></MetaDataObject>"
        ),
    )
    .unwrap();
    let (ctx, roots) = project(dir.path());
    let args = json!({"pattern": "бумага"});
    let list = ok(&MetadataList::new(roots), &ctx, args).await;
    assert_eq!(object_lines(&list), ["Справочник.Лист \"Цветная бумага\""]);

    let dir = tempfile::tempdir().unwrap();
    write_edt(
        dir.path(),
        "<Configuration><catalogs>Catalog.Лист</catalogs></Configuration>",
    );
    fs::create_dir_all(dir.path().join("src/Catalogs/Лист")).unwrap();
    fs::write(
        dir.path().join("src/Catalogs/Лист/Лист.mdo"),
        format!(
            "<Catalog><name>Лист</name>{gap}<objectBelonging>Adopted</objectBelonging></Catalog>"
        ),
    )
    .unwrap();
    let (ctx, roots) = project(dir.path());
    let list = ok(&MetadataList::new(roots), &ctx, json!({})).await;
    assert_eq!(
        object_lines(&list),
        ["Справочник.Лист [adopted into the extension]"]
    );
}

#[tokio::test]
async fn edt_languages_are_listed_and_opened_from_the_configuration() {
    let dir = tempfile::tempdir().unwrap();
    write_edt(
        dir.path(),
        "<Configuration><name>Пример</name>\
         <languages><name>Первый</name></languages>\
         <languages><name>Второй</name><synonym><key>ru</key><value>Язык примера</value>\
         </synonym></languages></Configuration>",
    );
    let (ctx, roots) = project(dir.path());
    let args = json!({"kind": "Language", "pattern": "ПРИМЕРА"});
    let list = ok(&MetadataList::new(roots.clone()), &ctx, args).await;
    assert_eq!(object_lines(&list), ["Язык.Второй \"Язык примера\""]);
    let tool = MetadataObject::new(roots);
    let text = ok(&tool, &ctx, json!({"name": "Язык.второй"})).await;
    assert!(text.starts_with("Язык.Второй \"Язык примера\"\n"), "{text}");
    assert!(
        text.ends_with("; file src/Configuration/Configuration.mdo"),
        "{text}"
    );
    let missing = run(&tool, &ctx, json!({"name": "Язык.Третий"})).await;
    assert_eq!(missing.status, ToolOutcome::Error);
}

#[tokio::test]
async fn language_results_include_the_other_edt_roots_and_descriptor_errors() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["First", "Second"] {
        let root = dir.path().join(name);
        fs::create_dir(&root).unwrap();
        write_edt(
            &root,
            "<Configuration><languages><name>Demo</name></languages>\
             <catalogs>Catalog.Stock</catalogs></Configuration>",
        );
    }
    let (ctx, roots) = project(dir.path());
    assert_eq!(roots.len(), 2);
    let broken = "First/src/Configuration/Configuration.mdo";
    fs::write(dir.path().join(broken), "<Configuration><languages>").unwrap();
    let object = MetadataObject::new(roots.clone());
    let list = MetadataList::new(roots);
    for text in [
        ok(&object, &ctx, json!({"name": "Language.Demo"})).await,
        ok(&list, &ctx, json!({"kind": "Language"})).await,
    ] {
        assert!(text.contains("Язык.Demo"), "{text}");
        assert!(
            text.contains(broken) && text.contains("XML parse error"),
            "{text}"
        );
    }
    for args in [json!({"kind": "Catalog"}), json!({})] {
        let text = ok(&list, &ctx, args).await;
        assert!(text.contains("Справочник.Stock"), "{text}");
        assert!(text.contains(broken) && text.contains("XML parse error"));
    }
    let missing = run(&object, &ctx, json!({"name": "Language.Absent"})).await;
    assert_eq!(missing.status, ToolOutcome::Error);
    assert!(missing.text.contains(broken));

    let second = "Second/src/Configuration/Configuration.mdo";
    fs::write(dir.path().join(second), "<Configuration>").unwrap();
    for result in [
        run(&object, &ctx, json!({"name": "Language.Demo"})).await,
        run(&list, &ctx, json!({"kind": "Language"})).await,
    ] {
        assert_eq!(result.status, ToolOutcome::Error);
        for path in [broken, second] {
            assert_eq!(result.text.matches(path).count(), 1, "{}", result.text);
        }
    }
}

#[tokio::test]
async fn metadata_object_is_the_same_in_both_formats() {
    let (cctx, croots) = configurator();
    let (ectx, eroots) = edt();
    for name in [
        "Справочник.Номенклатура",
        "Справочник.Контрагенты",
        "Документ.ЗаказКлиента",
        "ОбщийМодуль.ОбщегоНазначенияСервер",
        "Роль.Администратор",
        "Язык.Русский",
    ] {
        let c = logical(&croots, &cctx, name);
        let e = logical(&eroots, &ectx, name);
        assert!(!c.is_empty(), "{name}");
        assert_eq!(c, e, "{name}");
    }
    let order = logical(&croots, &cctx, "Документ.ЗаказКлиента");
    assert_eq!(
        order,
        [
            "None ЗаказКлиента Some(\"Заказ клиента\") None None ",
            "  Some(Attribute) Контрагент Some(\"Контрагент\") None None СправочникСсылка.Контрагенты",
            "  Some(Attribute) ДатаОтгрузки Some(\"Дата отгрузки\") None None Дата (дата)",
            "  Some(Attribute) Комментарий Some(\"Комментарий\") None None Строка",
            "  Some(TabularSection) Товары Some(\"Товары\") None None ",
            "    Some(Attribute) Номенклатура Some(\"Номенклатура\") None None СправочникСсылка.Номенклатура",
            "    Some(Attribute) Количество Some(\"Количество\") None None Число(15, 3)",
            "    Some(Attribute) Цена Some(\"Цена\") None None Число(15, 2)",
            "    Some(Attribute) Сумма Some(\"Сумма\") None None Число(15, 2)",
            "object module",
        ]
    );
}

#[tokio::test]
async fn metadata_object_text_names_attributes_forms_commands_and_modules() {
    let (ctx, roots) = configurator();
    let tool = MetadataObject::new(roots);
    let text = ok(&tool, &ctx, json!({"name": "Catalog.Номенклатура"})).await;
    let expected = "\
Справочник.Номенклатура
Where: Configuration \"ДемоКонфигурация\"";
    assert!(text.starts_with(expected), "{text}");
    let body: Vec<&str> = text.lines().skip(2).collect();
    assert_eq!(
        body,
        [
            "Comment: Товары и услуги",
            "Attributes (3):",
            "  Артикул: Строка(25)",
            "  Цена: Число(15, 2)",
            "  Услуга \"Это услуга\": Булево",
            "Forms (1):",
            "  ФормаЭлемента \"Форма элемента\"",
            "Commands (1):",
            "  ПечатьЦенника \"Печать ценника\"",
            "Modules:",
            "  object module: Catalogs/Номенклатура/Ext/ObjectModule.bsl",
            "  manager module: Catalogs/Номенклатура/Ext/ManagerModule.bsl",
            "  form module ФормаЭлемента: Catalogs/Номенклатура/Forms/ФормаЭлемента/Ext/Form/Module.bsl",
            "  command module ПечатьЦенника: Catalogs/Номенклатура/Commands/ПечатьЦенника/Ext/CommandModule.bsl",
        ]
    );
    assert!(
        text.lines()
            .nth(1)
            .unwrap()
            .ends_with("; file Catalogs/Номенклатура.xml"),
        "{text}"
    );
    // The EDT paths lead to the EDT files; letter case of the name does not matter.
    let (ectx, eroots) = edt();
    let edt_text = ok(
        &MetadataObject::new(eroots),
        &ectx,
        json!({"name": "справочник.номенклатура"}),
    )
    .await;
    assert!(
        edt_text.contains(
            "  form module ФормаЭлемента: DemoConfig/src/Catalogs/Номенклатура/Forms/ФормаЭлемента/Module.bsl"
        ),
        "{edt_text}"
    );
    let common = ok(
        &tool,
        &ctx,
        json!({"name": "CommonModule.ОбщегоНазначенияСервер"}),
    )
    .await;
    assert!(
        common.ends_with("  module: CommonModules/ОбщегоНазначенияСервер/Ext/Module.bsl"),
        "{common}"
    );
    for (args, wanted) in [
        (json!({"name": "Справочник.Нет"}), "was not found"),
        (json!({"name": "Номенклатура"}), "Kind.Name"),
        (
            json!({"name": "Ерунда.Номенклатура"}),
            "unknown metadata object kind",
        ),
        (
            json!({"name": "Справочник.../Configuration"}),
            "was not found",
        ),
        (json!({}), "name"),
    ] {
        let out = run(&tool, &ctx, args.clone()).await;
        assert_eq!(out.status, ToolOutcome::Error, "{args}");
        assert!(out.text.contains(wanted), "{args}: {}", out.text);
    }
}

#[tokio::test]
async fn several_roots_say_where_objects_come_from() {
    let (ctx, roots) = project(&onec_fixtures());
    assert!(roots.len() >= 3, "{roots:?}");
    let list = ok(
        &MetadataList::new(roots.clone()),
        &ctx,
        json!({"kind": "Справочник"}),
    )
    .await;
    assert!(list.contains("Extension \"Расширение1\""), "{list}");
    assert!(
        list.contains("Справочник.Номенклатура [adopted into the extension]"),
        "{list}"
    );
    let processor = ok(
        &MetadataList::new(roots.clone()),
        &ctx,
        json!({"kind": "ВнешняяОбработка"}),
    )
    .await;
    assert!(
        processor.contains("ВнешняяОбработка.ЗагрузкаЦен \"Загрузка цен из файла\""),
        "{processor}"
    );
    let object = ok(
        &MetadataObject::new(roots.clone()),
        &ctx,
        json!({"name": "Справочник.Номенклатура"}),
    )
    .await;
    // Configurator, EDT and the extension each have it.
    let sections: Vec<&str> = object.split("\n\n").collect();
    assert_eq!(sections.len(), 3, "{object}");
    let extension = sections
        .iter()
        .find(|s| s.contains("Extension \"Расширение1\""))
        .unwrap();
    assert!(
        extension.starts_with("Справочник.Номенклатура [adopted into the extension]"),
        "{extension}"
    );
    assert!(
        extension.contains("  Расш1_Штрихкод \"Штрихкод\": Строка(13)"),
        "{extension}"
    );
    assert!(
        extension.contains("object module: extension/Catalogs/Номенклатура/Ext/ObjectModule.bsl"),
        "{extension}"
    );
    let external = ok(
        &MetadataObject::new(roots),
        &ctx,
        json!({"name": "ExternalDataProcessor.ЗагрузкаЦен"}),
    )
    .await;
    assert!(
        external.contains("Tabular sections (1):\n  Цены\n    Артикул: Строка(25)"),
        "{external}"
    );
    assert!(
        external
            .contains("form module Форма: external/ЗагрузкаЦен/Forms/Форма/Ext/Form/Module.bsl"),
        "{external}"
    );
    assert!(
        external.contains("object module: external/ЗагрузкаЦен/Ext/ObjectModule.bsl"),
        "{external}"
    );
}

/// Copies a directory tree.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// Object files and the descriptor linked to files outside the project are not read.
#[cfg(unix)]
#[tokio::test]
async fn files_linked_from_outside_the_project_are_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    copy_tree(&onec_fixtures().join("configurator"), dir.path());
    let (ctx, roots) = project(dir.path());
    assert_eq!(roots.len(), 1);
    // `Catalogs/Контрагенты.xml` now points to a file outside with another synonym.
    let moved = outside.path().join("Контрагенты.xml");
    let linked = dir.path().join("Catalogs/Контрагенты.xml");
    fs::rename(&linked, &moved).unwrap();
    let content = fs::read_to_string(&moved).unwrap();
    let content = content.replacen(
        "<v8:content>Контрагенты</v8:content>",
        "<v8:content>Снаружи</v8:content>",
        1,
    );
    fs::write(&moved, content).unwrap();
    std::os::unix::fs::symlink(&moved, &linked).unwrap();

    let list = MetadataList::new(roots.clone());
    let all = ok(&list, &ctx, json!({})).await;
    assert!(all.contains("Справочник.Контрагенты\n"), "{all}");
    assert!(!all.contains("Снаружи"), "{all}");
    let found = ok(&list, &ctx, json!({"pattern": "снаружи"})).await;
    assert_eq!(found, "nothing found");
    let object = run(
        &MetadataObject::new(roots.clone()),
        &ctx,
        json!({"name": "Справочник.Контрагенты"}),
    )
    .await;
    assert_eq!(object.status, ToolOutcome::Error, "{}", object.text);
    assert_eq!(
        object.text,
        "Catalogs/Контрагенты.xml: the link leads outside the project, the file is not read"
    );

    // The descriptor itself.
    let descriptor = dir.path().join("Configuration.xml");
    let moved = outside.path().join("Configuration.xml");
    fs::rename(&descriptor, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &descriptor).unwrap();
    let out = run(&list, &ctx, json!({})).await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(out.text.contains("outside the project"), "{}", out.text);
}

#[tokio::test]
async fn malformed_xml_is_a_tool_error() {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(&onec_fixtures().join("configurator"), dir.path());
    let (ctx, roots) = project(dir.path());
    assert_eq!(roots.len(), 1);
    let object = ctx.project_root.join("Catalogs").join("Номенклатура.xml");
    fs::write(
        &object,
        "<MetaDataObject><Catalog><Properties><Name>Номенклатура</Name></Catalog>",
    )
    .unwrap();
    let out = run(
        &MetadataObject::new(roots.clone()),
        &ctx,
        json!({"name": "Справочник.Номенклатура"}),
    )
    .await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(
        out.text
            .starts_with("Catalogs/Номенклатура.xml: XML parse error"),
        "{}",
        out.text
    );
    // The list still shows the object (without a synonym); a broken configuration file is an error.
    let list = ok(
        &MetadataList::new(roots.clone()),
        &ctx,
        json!({"kind": "Catalog"}),
    )
    .await;
    assert!(list.contains("Справочник.Номенклатура"), "{list}");
    fs::write(
        ctx.project_root.join("Configuration.xml"),
        "<MetaDataObject><Configuration>",
    )
    .unwrap();
    let out = run(&MetadataList::new(roots), &ctx, json!({})).await;
    assert_eq!(out.status, ToolOutcome::Error, "{}", out.text);
    assert!(
        out.text.contains("Configuration.xml: XML parse error"),
        "{}",
        out.text
    );
}

#[tokio::test]
async fn object_files_in_utf16_and_windows_1251_are_read() {
    let dir = tempfile::tempdir().unwrap();
    copy_tree(&onec_fixtures().join("configurator"), dir.path());
    let (ctx, roots) = project(dir.path());
    let catalog = ctx.project_root.join("Catalogs").join("Контрагенты.xml");
    let text = fs::read_to_string(&catalog).unwrap();
    let text = text.trim_start_matches('\u{feff}');
    let mut utf16 = vec![0xFF, 0xFE];
    text.encode_utf16()
        .for_each(|u| utf16.extend_from_slice(&u.to_le_bytes()));
    fs::write(&catalog, utf16).unwrap();
    let module = ctx
        .project_root
        .join("Catalogs/Контрагенты/Ext/ManagerModule.bsl");
    let (bytes, _, _) =
        encoding_rs::WINDOWS_1251.encode("Процедура Проверка() Экспорт\r\nКонецПроцедуры\r\n");
    fs::write(&module, bytes).unwrap();
    let object = ok(
        &MetadataObject::new(roots),
        &ctx,
        json!({"name": "Справочник.Контрагенты"}),
    )
    .await;
    assert!(object.contains("  ИНН: Строка(12)"), "{object}");
    let outline = ok(
        &BslOutline,
        &ctx,
        json!({"path": "Catalogs/Контрагенты/Ext/ManagerModule.bsl"}),
    )
    .await;
    assert!(
        outline.ends_with("\n1-2 Процедура Проверка Экспорт"),
        "{outline}"
    );
}

#[tokio::test]
async fn outline_of_a_fixture_module() {
    let (ctx, _) = configurator();
    let text = ok(
        &BslOutline,
        &ctx,
        json!({"path": "Catalogs/Номенклатура/Ext/ObjectModule.bsl"}),
    )
    .await;
    assert_eq!(
        text,
        "Catalogs/Номенклатура/Ext/ObjectModule.bsl: 36 lines, 2 procedures and functions\n\
         5-17 Процедура ПередЗаписью | region: ОбработчикиСобытий\n\
         24-30 Функция ПредставлениеДляЦенника Экспорт | region: СлужебныеПроцедурыИФункции | // Возвращает представление для ценника."
    );
}

#[tokio::test]
async fn outline_of_tricky_code() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let ctx = ToolContext::new(root.clone(), root.clone());
    let module = "\
#Region Public
#Область Вложенная
// Первая строка комментария.
// Вторая.
&НаСервере
Функция Расчёт(Знач А, Б = \"КонецФункции\") Экспорт
\tТекст = \"Процедура Ложная()
\t|КонецПроцедуры\";
\t// Процедура ВКомментарии()
\tВозврат А;
EndFunction
#КонецОбласти
#EndRegion

&AtClient
async PROCEDURE OnOpen(Cancel)
\tA = 1;
";
    fs::write(root.join("М.bsl"), module).unwrap();
    let text = ok(&BslOutline, &ctx, json!({"path": "М.bsl"})).await;
    assert_eq!(
        text,
        "М.bsl: 17 lines, 2 procedures and functions\n\
         6-11 Функция Расчёт Экспорт | &НаСервере | region: Public / Вложенная | // Первая строка комментария.\n\
         16-17 (not closed: no EndProcedure/EndFunction) Асинх Процедура OnOpen | &AtClient"
    );
}

#[tokio::test]
async fn outline_of_a_large_module_completes_and_is_cut_with_a_note() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let ctx = ToolContext::new(root.clone(), root.clone());
    let mut module = String::from("#Область Большая\r\n");
    for i in 0..3000 {
        module.push_str(&format!(
            "// Метод {i}.\r\nПроцедура Метод{i}(Параметр) Экспорт\r\n\tТекст = \"Процедура\r\n\t|КонецПроцедуры\";\r\n\tА = {i};\r\nКонецПроцедуры\r\n\r\n"
        ));
    }
    module.push_str("#КонецОбласти\r\n");
    assert!(module.lines().count() > 20_000);
    fs::write(root.join("big.bsl"), &module).unwrap();
    let started = Instant::now();
    let out = run(&BslOutline, &ctx, json!({"path": "big.bsl"})).await;
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(out.status, ToolOutcome::Ok);
    assert!(
        out.text.chars().count() <= ctx.limits.max_output_chars,
        "{}",
        out.text.len()
    );
    assert!(
        out.text
            .starts_with("big.bsl: 21002 lines, 3000 procedures and functions\n"),
        "{}",
        &out.text[..200]
    );
    assert!(
        out.text
            .contains("\n3-7 Процедура Метод0 Экспорт | region: Большая | // Метод 0.\n")
    );
    let note = out.text.lines().last().unwrap();
    assert!(note.starts_with("… "), "{note}");
    assert!(
        note.contains("of 3000") && note.contains("read_file") && note.contains("offset="),
        "{note}"
    );
    // The note names the first line of the first method left out.
    let shown: usize = note
        .trim_start_matches("… ")
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        note.contains(&format!("offset={}", 3 + shown * 7)),
        "{note}"
    );
}

#[tokio::test]
async fn outline_errors_and_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    let ctx = ToolContext::new(root.clone(), root.clone());
    let missing = run(&BslOutline, &ctx, json!({"path": "нет.bsl"})).await;
    assert_eq!(missing.status, ToolOutcome::Error);
    fs::write(root.join(".env"), "Процедура А()\nКонецПроцедуры\n").unwrap();
    let secret = run(&BslOutline, &ctx, json!({"path": ".env"})).await;
    assert_eq!(secret.status, ToolOutcome::Error);
    assert!(
        secret.text.contains("a file with secrets"),
        "{}",
        secret.text
    );
    fs::write(root.join("bin.bsl"), [0u8, 1, 2, 0]).unwrap();
    let binary = run(&BslOutline, &ctx, json!({"path": "bin.bsl"})).await;
    assert_eq!(binary.status, ToolOutcome::Error);
    fs::write(root.join("empty.bsl"), "").unwrap();
    assert_eq!(
        ok(&BslOutline, &ctx, json!({"path": "empty.bsl"})).await,
        "empty.bsl: 0 lines, 0 procedures and functions\n(no procedures or functions)"
    );
}

#[test]
fn read_only_paths_and_summaries() {
    let (ctx, roots) = configurator();
    let list = MetadataList::new(roots.clone());
    let object = MetadataObject::new(roots);
    let args = json!({"path": "a/b.bsl", "kind": "Справочник", "pattern": "ном", "name": "Справочник.Номенклатура"});
    assert_eq!(BslOutline.risk(&args, &ctx), Risk::ReadOnly);
    assert_eq!(list.risk(&args, &ctx), Risk::ReadOnly);
    assert_eq!(object.risk(&args, &ctx), Risk::ReadOnly);
    assert_eq!(
        BslOutline.paths(&args, &ctx),
        [PathAccess::Read(PathBuf::from("a/b.bsl"))]
    );
    assert_eq!(
        list.paths(&args, &ctx),
        [PathAccess::Read(ctx.project_root.join(""))]
    );
    assert_eq!(BslOutline.summary(&args, &ctx), "a/b.bsl");
    assert_eq!(list.summary(&args, &ctx), "Справочник ном");
    assert_eq!(object.summary(&args, &ctx), "Справочник.Номенклатура");
}

fn registry_names(roots: Vec<OnecRoot>) -> Vec<String> {
    let mut registry = ToolRegistry::new();
    naparnik_tools::register_all(&mut registry).unwrap();
    if !roots.is_empty() {
        naparnik_tools::register_onec_tools(&mut registry, roots).unwrap();
    }
    registry.names()
}

#[test]
fn exact_definitions_of_the_tools() {
    let (_, roots) = configurator();
    let mut registry = ToolRegistry::new();
    naparnik_tools::register_onec_tools(&mut registry, roots).unwrap();
    let message = OutgoingMessage::user(None, "x", registry.client_tools());
    let sent = serde_json::to_value(&message).unwrap();
    assert_eq!(
        sent["tools"],
        json!([
            {
                "name": "bsl_outline",
                "description": "Outline of a 1C .bsl module: each procedure and function with its line range, Export, directives, annotations and #Region. Cheaper than reading a large module.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"}
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }
            },
            {
                "name": "form_outline",
                "description": "Structure of a 1C managed form (Ext/Form.xml or Form.form): title, attributes with types, commands with their procedures, parameters, the tree of elements with data paths, event handlers with procedure names. Cheaper than reading the form file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "The form file, the directory of the form or its module"},
                        "only": {"type": "string", "enum": ["elements", "attributes", "commands", "parameters", "events"]}
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }
            },
            {
                "name": "metadata_list",
                "description": "Lists the 1C metadata objects of every configuration, extension and external data processor as Kind.Name \"synonym\"; at most 200 lines, narrow with kind and pattern.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "kind": {"type": "string", "description": "Russian or English: Справочник/Catalog, Документ/Document, ОбщийМодуль/CommonModule, ..."},
                        "pattern": {"type": "string", "description": "Name or synonym substring, case-insensitive"}
                    },
                    "required": [],
                    "additionalProperties": false
                }
            },
            {
                "name": "metadata_object",
                "description": "Structure of a 1C metadata object in each configuration or extension that has it: attributes with types, tabular sections, dimensions, resources, forms, commands, templates, module paths; posting and register records, common module contexts, handlers, register periodicity and write mode (defaults omitted).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": {"type": "string", "description": "Kind.Name, e.g. Справочник.Номенклатура"}
                    },
                    "required": ["name"],
                    "additionalProperties": false
                }
            }
        ])
    );
}

#[test]
fn tools_only_in_a_1c_project() {
    let plain = tempfile::tempdir().unwrap();
    let (_, none) = project(plain.path());
    assert!(none.is_empty());
    let names = registry_names(none);
    assert!(
        !names
            .iter()
            .any(|n| n.ends_with("_outline") || n.starts_with("metadata_")),
        "{names:?}"
    );
    let (_, roots) = configurator();
    let names = registry_names(roots);
    for wanted in [
        "bsl_outline",
        "form_outline",
        "metadata_list",
        "metadata_object",
    ] {
        assert!(names.iter().any(|n| n == wanted), "{names:?}");
    }
}
