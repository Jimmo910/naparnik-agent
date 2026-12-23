#![allow(clippy::unwrap_used, clippy::expect_used)]
//! The properties of `metadata_object` that decide where code goes, on small invented object
//! files of both dump formats. Each case gives the same answer for both.

use std::fs;
use std::path::PathBuf;

use naparnik_core::onec::{DumpFormat, OnecRoot, RootKind};
use naparnik_core::tool::{Tool, ToolContext, ToolOutcome};
use naparnik_tools::onec::{MetadataObject, kinds};
use serde_json::json;

fn root(format: DumpFormat, path: &str, descriptor: &str) -> OnecRoot {
    OnecRoot {
        kind: RootKind::Configuration,
        format,
        path: PathBuf::from(path),
        descriptor: PathBuf::from(descriptor),
        name: "Тест".to_owned(),
        synonym: None,
        compatibility_mode: None,
        platform_version: None,
    }
}

/// `metadata_object` of one root, without the two lines of the name and the place.
async fn body(ctx: &ToolContext, root: OnecRoot, object: &str) -> String {
    let tool = MetadataObject::new(vec![root]);
    let out = tool.run(json!({ "name": object }), ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    out.text.lines().skip(2).collect::<Vec<_>>().join("\n")
}

/// Writes object `kind` in both formats (`properties` and `attributes` of a Configurator file,
/// `inline` of an EDT one) and returns what is shown below the header.
async fn shown(kind: &str, properties: &str, attributes: &str, inline: &str) -> String {
    let tmp = tempfile::tempdir().unwrap();
    let dir = fs::canonicalize(tmp.path()).unwrap();
    let dumps = kinds::find(kind).unwrap().dir;
    let configurator = dir.join("cf").join(dumps);
    fs::create_dir_all(&configurator).unwrap();
    fs::write(
        configurator.join("Объект.xml"),
        format!(
            "<MetaDataObject xmlns:v8=\"http://v8.1c.ru/8.1/data/core\" \
             xmlns:xr=\"http://v8.1c.ru/8.3/xcf/readable\">\
             <{kind}><Properties><Name>Объект</Name>{properties}</Properties>\
             <ChildObjects>{attributes}</ChildObjects></{kind}></MetaDataObject>"
        ),
    )
    .unwrap();
    let edt = dir.join("edt/src").join(dumps).join("Объект");
    fs::create_dir_all(&edt).unwrap();
    fs::write(
        edt.join("Объект.mdo"),
        format!(
            "<mdclass:{kind} xmlns:mdclass=\"http://g5.1c.ru/v8/dt/metadata/mdclass\">\
             <name>Объект</name>{inline}</mdclass:{kind}>"
        ),
    )
    .unwrap();
    let ctx = ToolContext::new(dir.clone(), dir);
    let object = format!("{kind}.Объект");
    let cf = root(DumpFormat::Configurator, "cf", "cf/Configuration.xml");
    let from_cf = body(&ctx, cf, &object).await;
    let descriptor = "edt/src/Configuration/Configuration.mdo";
    let from_edt = body(&ctx, root(DumpFormat::Edt, "edt", descriptor), &object).await;
    assert_eq!(from_cf, from_edt, "{kind}");
    from_cf
}

#[tokio::test]
async fn a_document_says_its_posting_and_register_records() {
    let text = shown(
        "Document",
        "<Posting>Deny</Posting><RealTimePosting>Deny</RealTimePosting><RegisterRecords>\
         <xr:Item>AccumulationRegister.Остатки</xr:Item>\
         <xr:Item>InformationRegister.Цены</xr:Item></RegisterRecords><Unknown>x</Unknown>",
        // The same names at other levels are not the document's own properties.
        "<Attribute><Properties><Name>Склад</Name><Use>ForItem</Use><Posting>Allow</Posting>\
         <Type><v8:Type>cfg:CatalogRef.Склады</v8:Type></Type></Properties></Attribute>",
        "<posting>Deny</posting><realTimePosting>Deny</realTimePosting>\
         <registerRecords>AccumulationRegister.Остатки</registerRecords>\
         <registerRecords>InformationRegister.Цены</registerRecords><unknown>x</unknown>\
         <standardAttributes><posting>Allow</posting><use>true</use></standardAttributes>\
         <attributes><name>Склад</name><use>ForItem</use><posting>Allow</posting>\
         <type><types>CatalogRef.Склады</types></type></attributes>",
    )
    .await;
    assert_eq!(
        text,
        "Posting: Deny\n\
         Register records (2): РегистрНакопления.Остатки, РегистрСведений.Цены\n\
         Attributes (1):\n  Склад: СправочникСсылка.Склады"
    );
    // Allowed posting is said too; EDT leaves it out as the default.
    let plain = shown(
        "Document",
        "<Posting>Allow</Posting><RegisterRecords/>",
        "",
        "",
    )
    .await;
    assert_eq!(plain, "Posting: Allow");
    // An adopted document does not tell what the extended configuration has.
    let adopted = shown(
        "Document",
        "<ObjectBelonging>Adopted</ObjectBelonging><RegisterRecords/>",
        "",
        "<objectBelonging>Adopted</objectBelonging>",
    )
    .await;
    assert_eq!(adopted, "");
}

/// The limit of the result is 30 000 characters.
#[tokio::test]
async fn a_hundred_registers_of_a_document_fit_the_result() {
    let mut items = String::new();
    let mut elements = String::new();
    for i in 0..100 {
        let name = format!("AccumulationRegister.Регистр{i:03}");
        items.push_str(&format!("<xr:Item>{name}</xr:Item>"));
        elements.push_str(&format!("<registerRecords>{name}</registerRecords>"));
    }
    let text = shown(
        "Document",
        &format!("<RegisterRecords>{items}</RegisterRecords>"),
        "",
        &elements,
    )
    .await;
    assert!(
        text.starts_with("Posting: Allow\nRegister records (100): РегистрНакопления.Регистр000, "),
        "{text}"
    );
    assert!(
        text.ends_with("РегистрНакопления.Регистр049, and 50 more"),
        "{text}"
    );
    assert!(text.chars().count() < 3_000, "{text}");
}

#[tokio::test]
async fn a_common_module_says_where_it_runs() {
    let text = shown(
        "CommonModule",
        "<Global>true</Global><ClientManagedApplication>true</ClientManagedApplication>\
         <Server>true</Server><ExternalConnection>true</ExternalConnection>\
         <ClientOrdinaryApplication>false</ClientOrdinaryApplication>\
         <ServerCall>true</ServerCall><Privileged>true</Privileged>\
         <ReturnValuesReuse>DuringSession</ReturnValuesReuse>",
        "",
        "<global>true</global><clientManagedApplication>true</clientManagedApplication>\
         <server>true</server><externalConnection>true</externalConnection>\
         <serverCall>true</serverCall><privileged>true</privileged>\
         <returnValuesReuse>DuringSession</returnValuesReuse>",
    )
    .await;
    assert_eq!(
        text,
        "Contexts: Server, ClientManagedApplication, ExternalConnection\n\
         Flags: Global, ServerCall, Privileged\n\
         Return values reuse: DuringSession"
    );
    // The contexts are said even when there are none; the `extension` block of an adopted EDT
    // module is not the module's own flags.
    let nowhere = shown(
        "CommonModule",
        "<Global>false</Global><Server>false</Server>\
         <ReturnValuesReuse>DontUse</ReturnValuesReuse>",
        "",
        "<extension><server>Checked</server></extension>",
    )
    .await;
    assert_eq!(nowhere, "Contexts: none");
}

#[tokio::test]
async fn a_subscription_names_its_source_event_and_handler() {
    let text = shown(
        "EventSubscription",
        "<Source><v8:Type>cfg:DocumentObject.Приход</v8:Type>\
         <v8:Type>cfg:InformationRegisterRecordSet.Цены</v8:Type>\
         <v8:TypeSet>cfg:CatalogObject</v8:TypeSet></Source>\
         <Event>BeforeWrite</Event><Handler>CommonModule.Подписки.ПередЗаписью</Handler>",
        "",
        "<source><types>DocumentObject.Приход</types>\
         <types>InformationRegisterRecordSet.Цены</types><types>CatalogObject</types></source>\
         <event>BeforeWrite</event><handler>CommonModule.Подписки.ПередЗаписью</handler>",
    )
    .await;
    assert_eq!(
        text,
        "Source (3): ДокументОбъект.Приход, РегистрСведенийНаборЗаписей.Цены, CatalogObject\n\
         Event: BeforeWrite\n\
         Handler: CommonModule.Подписки.ПередЗаписью"
    );
    // A source in an element of another name is shown as it is written, not lost.
    let other = shown(
        "EventSubscription",
        "<Source><v8:TypeId>00000000-0000-4000-8000-000000000001</v8:TypeId></Source>",
        "",
        "<source><other>00000000-0000-4000-8000-000000000001</other></source>",
    )
    .await;
    assert_eq!(other, "Source (1): 00000000-0000-4000-8000-000000000001");
}

#[tokio::test]
async fn a_scheduled_job_names_its_method() {
    let text = shown(
        "ScheduledJob",
        "<MethodName>CommonModule.Обмен.Выгрузить</MethodName><Key>Ключ</Key>\
         <Use>true</Use><Predefined>false</Predefined>",
        "",
        "<methodName>CommonModule.Обмен.Выгрузить</methodName><key>Ключ</key>\
         <use>true</use>",
    )
    .await;
    assert_eq!(text, "Method: CommonModule.Обмен.Выгрузить\nUse: true");
    // A job that is off says so; EDT leaves `false` out.
    let off = shown(
        "ScheduledJob",
        "<MethodName>CommonModule.Обмен.Выгрузить</MethodName><Use>false</Use>\
         <Predefined>true</Predefined>",
        "",
        "<methodName>CommonModule.Обмен.Выгрузить</methodName><predefined>true</predefined>",
    )
    .await;
    assert_eq!(
        off,
        "Method: CommonModule.Обмен.Выгрузить\nUse: false\nFlags: Predefined"
    );
}

#[tokio::test]
async fn registers_say_periodicity_write_mode_and_type() {
    let text = shown(
        "InformationRegister",
        "<InformationRegisterPeriodicity>Day</InformationRegisterPeriodicity>\
         <WriteMode>RecorderSubordinate</WriteMode>",
        "",
        "<informationRegisterPeriodicity>Day</informationRegisterPeriodicity>\
         <writeMode>RecorderSubordinate</writeMode>",
    )
    .await;
    assert_eq!(text, "Periodicity: Day\nWrite mode: RecorderSubordinate");
    // EDT leaves the defaults out.
    let plain = shown(
        "InformationRegister",
        "<InformationRegisterPeriodicity>Nonperiodical</InformationRegisterPeriodicity>\
         <WriteMode>Independent</WriteMode>",
        "",
        "",
    )
    .await;
    assert_eq!(plain, "");
    let turnovers = shown(
        "AccumulationRegister",
        "<RegisterType>Turnovers</RegisterType>",
        "",
        "<registerType>Turnovers</registerType>",
    )
    .await;
    assert_eq!(turnovers, "Register type: Turnovers");
    let balance = shown(
        "AccumulationRegister",
        "<RegisterType>Balance</RegisterType>",
        "",
        "",
    )
    .await;
    assert_eq!(balance, "");
}
