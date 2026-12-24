#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Edits of objects on vendor support through the engine, with the real file tools.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use naparnik_api::{Budget, BudgetLimits, OutgoingContent, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules, SupportMode};
use naparnik_core::engine::{Engine, EngineConfig};
use naparnik_core::onec::support::SupportLock;
use naparnik_core::permissions::{Confirmations, PermissionPolicy};
use naparnik_core::protocol::{Decision, Event, Op};
use naparnik_core::tool::{Tool, ToolContext, ToolRegistry};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use naparnik_tools::onec::MetadataObject;
use serde_json::json;

const WAIT: Duration = Duration::from_secs(20);
const CONFIGURATION: &str = "00000000-0000-4000-8000-000000000001";
const LOCKED: &str = "00000000-0000-4000-8000-000000000002";
const EDITABLE: &str = "00000000-0000-4000-8000-000000000003";

/// A dump with the locked catalog `Товары` and the editable one `Склады`.
fn dump() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    fs::create_dir_all(root.join("Ext")).unwrap();
    for (name, class, id) in [
        ("Configuration", "Configuration", CONFIGURATION),
        ("Catalogs/Товары", "Catalog", LOCKED),
        ("Catalogs/Склады", "Catalog", EDITABLE),
    ] {
        fs::create_dir_all(root.join(name).join("Ext")).unwrap();
        let short = name.rsplit('/').next().unwrap();
        let text = format!(
            "<MetaDataObject><{class} uuid=\"{id}\"><Properties><Name>{short}</Name></Properties>\
             </{class}></MetaDataObject>"
        );
        fs::write(root.join(format!("{name}.xml")), text).unwrap();
    }
    let rules = [(1, CONFIGURATION), (0, LOCKED), (1, EDITABLE)];
    fs::write(root.join(SUPPORT_FILE), support(&[&rules])).unwrap();
    (tmp, root)
}

const SUPPORT_FILE: &str = "Ext/ParentConfigurations.bin";

/// A support file with the rules of each vendor, `(rule, object)`, and the numbers after them.
fn support(vendors: &[&[(u32, &str)]]) -> String {
    let blocks: Vec<String> = vendors
        .iter()
        .map(|rules| {
            let records = rules.iter();
            let records = records.map(|(rule, id)| format!(",{rule},0,{id},{id}"));
            let records: String = records.collect();
            format!(
                "{CONFIGURATION},0,{CONFIGURATION},\"1.0\",\"Фирма\",\"Демо\",{}{records}",
                rules.len()
            )
        })
        .collect();
    let tail = ",1,0,0,2,0".repeat(1 + 2 * vendors.len());
    format!(
        "\u{feff}{{6,0,{},{}{tail}}}",
        vendors.len(),
        blocks.join(",0,0,")
    )
}

/// The dump with a command in each catalog: an editable one in the locked `Товары`, a locked one in
/// the editable `Склады`. Returns the files of their modules.
fn with_commands(root: &Path) -> [&'static str; 2] {
    let (of_locked, of_editable) = (
        "00000000-0000-4000-8000-000000000004",
        "00000000-0000-4000-8000-000000000005",
    );
    for (name, id, command) in [
        ("Товары", LOCKED, of_locked),
        ("Склады", EDITABLE, of_editable),
    ] {
        let text = format!(
            "<MetaDataObject><Catalog uuid=\"{id}\"><Properties><Name>{name}</Name></Properties>\
             <ChildObjects><Command uuid=\"{command}\"><Properties><Name>Печать</Name></Properties>\
             </Command></ChildObjects></Catalog></MetaDataObject>"
        );
        fs::write(root.join(format!("Catalogs/{name}.xml")), text).unwrap();
    }
    let rules = [
        (1, CONFIGURATION),
        (0, LOCKED),
        (1, EDITABLE),
        (1, of_locked),
        (0, of_editable),
    ];
    fs::write(root.join(SUPPORT_FILE), support(&[&rules])).unwrap();
    [
        "Catalogs/Товары/Commands/Печать/Ext/CommandModule.bsl",
        "Catalogs/Склады/Commands/Печать/Ext/CommandModule.bsl",
    ]
}

/// The same configuration as a 1C:EDT project.
fn edt_project() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    for (dir, class, id) in [
        ("Configuration", "Configuration", CONFIGURATION),
        ("Catalogs/Товары", "Catalog", LOCKED),
        ("Catalogs/Склады", "Catalog", EDITABLE),
    ] {
        let short = dir.rsplit('/').next().unwrap();
        let text = format!(
            "<mdclass:{class} xmlns:mdclass=\"http://g5.1c.ru/v8/dt/metadata/mdclass\" \
             uuid=\"{id}\"><name>{short}</name></mdclass:{class}>"
        );
        let dir = root.join("src").join(dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{short}.mdo")), text).unwrap();
    }
    let project = "<projectDescription><natures><nature>\
                   com._1c.g5.v8.dt.core.V8ConfigurationNature</nature></natures>\
                   </projectDescription>";
    fs::write(root.join(".project"), project).unwrap();
    let support = format!(
        "<distributionSupport:DistributionSupport \
         xmlns:distributionSupport=\"http://g5.1c.ru/v8/dt/distribution/model\" version=\"6\">\
         <parentConfigurationInfos id=\"{CONFIGURATION}\">\
         <items userId=\"{LOCKED}\" parentId=\"{LOCKED}\" used=\"true\"/>\
         <items userId=\"{EDITABLE}\" parentId=\"{EDITABLE}\" userMode=\"ChangesAllowed\" \
         used=\"true\"/></parentConfigurationInfos></distributionSupport:DistributionSupport>"
    );
    let file = root.join("src/Configuration/Configuration.distr");
    fs::write(file, support).unwrap();
    (tmp, root)
}

struct Setup {
    mode: PermissionMode,
    confirmations: Confirmations,
    rules: PermissionRules,
    support: SupportMode,
    non_interactive: bool,
}

impl Setup {
    fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            confirmations: Confirmations::Normal,
            rules: PermissionRules::default(),
            support: SupportMode::Ask,
            non_interactive: false,
        }
    }
}

/// What the user was asked: the reason and whether "always" was offered.
type Question = (String, bool);

/// One turn that writes the new files `paths` in one message; every question gets `decision`.
#[allow(clippy::panic)] // test helper: panicking fails the test
async fn write(
    root: &Path,
    setup: &Setup,
    paths: &[&str],
    decision: &Decision,
) -> (Vec<Question>, Vec<(ToolStatus, String)>) {
    let mut tools = ToolRegistry::new();
    naparnik_tools::register_all(&mut tools).unwrap();
    let args: Vec<(String, String)> = (0..)
        .zip(paths)
        .map(|(n, path): (usize, _)| {
            let args = json!({"path": path, "content": "x"});
            (format!("w{n}"), args.to_string())
        })
        .collect();
    let calls: Vec<(&str, &str, &str)> = args
        .iter()
        .map(|(id, args)| (id.as_str(), "write_file", args.as_str()))
        .collect();
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
        )
        .expect_send(
            SseBuilder::new()
                .assistant_start("a2", "t1")
                .assistant_final("a2", "t1", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(Budget {
            limits: BudgetLimits::default(),
        }));
    let policy = PermissionPolicy::new(setup.mode, &setup.rules, root, Vec::new())
        .unwrap()
        .with_confirmations(setup.confirmations);
    let mut config = EngineConfig::new(root.to_path_buf(), root.to_path_buf());
    config.session_id = "s1".to_owned();
    config.non_interactive = setup.non_interactive;
    config.support = Arc::new(SupportLock::new(setup.support));
    let mut engine = Engine::spawn(script.shared(), tools, policy, config);
    let send = |op| engine.ops.send(op).unwrap();
    send(Op::UserInput {
        text: "go".to_owned(),
    });
    let mut questions = Vec::new();
    loop {
        let event = tokio::time::timeout(WAIT, engine.events.recv());
        match event.await.unwrap().unwrap() {
            Event::ApprovalRequested {
                request_id,
                reason,
                always,
                ..
            } => {
                questions.push((reason.unwrap_or_default(), always.is_some()));
                send(Op::Approval {
                    request_id,
                    decision: decision.clone(),
                });
            }
            Event::TurnCompleted { .. } => break,
            Event::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    send(Op::Shutdown);
    let ended = tokio::time::timeout(WAIT, &mut engine.task);
    ended.await.unwrap().unwrap();

    let sent = script.sent();
    let OutgoingContent::ToolResults(results) = &sent[1].1.content else {
        panic!("not tool results: {:?}", sent[1].1);
    };
    let results = results.iter();
    let results = results.map(|r| (r.status, r.content.clone().unwrap_or_default()));
    (questions, results.collect())
}

const LOCKED_FILE: &str = "Catalogs/Товары/Ext/ObjectModule.bsl";

#[tokio::test]
async fn a_locked_object_is_asked_about_in_every_mode() {
    let allowed = PermissionRules {
        allow: vec!["write_file".into()],
        ..PermissionRules::default()
    };
    let yolo = Setup {
        confirmations: Confirmations::SkipAll,
        ..Setup::new(PermissionMode::FullAuto)
    };
    let by_rule = Setup {
        rules: allowed,
        ..Setup::new(PermissionMode::Ask)
    };
    let setups = [
        Setup::new(PermissionMode::Ask),
        Setup::new(PermissionMode::AutoEdit),
        Setup::new(PermissionMode::FullAuto),
        yolo,
        by_rule,
    ];
    for setup in setups {
        let (_tmp, root) = dump();
        let mode = setup.mode;
        let (questions, results) = write(&root, &setup, &[LOCKED_FILE], &Decision::Allow).await;
        let [(reason, always)] = questions.as_slice() else {
            unreachable!("{mode}: {questions:?}")
        };
        assert!(reason.contains("на замке: Catalogs/Товары."), "{reason}");
        assert!(reason.contains("расширение"), "{reason}");
        assert!(!always, "{mode}");
        assert_eq!(results[0].0, ToolStatus::Ok, "{mode}: {results:?}");
        assert!(root.join(LOCKED_FILE).exists());
    }
}

#[tokio::test]
async fn one_question_per_object_and_none_about_an_editable_one() {
    let (_tmp, root) = dump();
    let paths = [
        "Catalogs/Склады/Ext/ObjectModule.bsl",
        LOCKED_FILE,
        "Catalogs/Товары/Ext/ManagerModule.bsl",
    ];
    let setup = Setup::new(PermissionMode::AutoEdit);
    // "Always" is not offered; a front end that sends it gets a plain "yes".
    let (questions, results) = write(&root, &setup, &paths, &Decision::AllowAlways).await;
    assert_eq!(questions.len(), 1, "{questions:?}");
    for (status, text) in results {
        assert_eq!(status, ToolStatus::Ok, "{text}");
    }
}

#[tokio::test]
async fn a_refusal_names_the_reason() {
    let deny_rule = PermissionRules {
        deny: vec!["write_file".into()],
        ..PermissionRules::default()
    };
    let auto = || Setup::new(PermissionMode::FullAuto);
    let exec = Setup {
        non_interactive: true,
        ..auto()
    };
    let exec_yolo = Setup {
        non_interactive: true,
        confirmations: Confirmations::SkipAll,
        ..auto()
    };
    let by_setting = Setup {
        support: SupportMode::Deny,
        ..auto()
    };
    let by_rule = Setup {
        rules: deny_rule,
        ..auto()
    };
    let lock = "on vendor support and locked: Catalogs/Товары.";
    for (setup, asked, why) in [
        (auto(), 1, lock),
        (exec, 0, lock),
        (exec_yolo, 0, lock),
        (by_setting, 0, lock),
        (by_rule, 0, "denied by the rule write_file"),
    ] {
        let (_tmp, root) = dump();
        let no = Decision::Deny { comment: None };
        let (questions, results) = write(&root, &setup, &[LOCKED_FILE], &no).await;
        assert_eq!(questions.len(), asked, "{why}");
        assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
        assert!(results[0].1.contains(why), "{results:?}");
        assert!(!root.join(LOCKED_FILE).exists());
    }
}

/// An agent in `exec` gets the note that nobody can answer as such a comment.
#[tokio::test]
async fn a_comment_does_not_replace_the_reason() {
    let (_tmp, root) = dump();
    let no = Decision::Deny {
        comment: Some("не сейчас".to_owned()),
    };
    let setup = Setup::new(PermissionMode::FullAuto);
    let (_, results) = write(&root, &setup, &[LOCKED_FILE], &no).await;
    let (status, text) = &results[0];
    assert_eq!(*status, ToolStatus::Rejected);
    for part in ["не сейчас", "locked: Catalogs/Товары.", "extension"] {
        assert!(text.contains(part), "{text}");
    }
}

fn exec() -> Setup {
    Setup {
        non_interactive: true,
        ..Setup::new(PermissionMode::FullAuto)
    }
}

#[tokio::test]
async fn exec_reads_the_rules_of_several_vendors() {
    let (_tmp, root) = dump();
    let vendors: [&[(u32, &str)]; 3] = [
        &[(1, CONFIGURATION), (1, LOCKED)],
        &[(0, LOCKED)],
        &[(1, EDITABLE)],
    ];
    fs::write(root.join(SUPPORT_FILE), support(&vendors)).unwrap();
    let paths = [LOCKED_FILE, "Catalogs/Склады/Ext/ObjectModule.bsl"];
    let (_, results) = write(&root, &exec(), &paths, &Decision::Allow).await;
    let statuses: Vec<ToolStatus> = results.iter().map(|(status, _)| *status).collect();
    let expected = [ToolStatus::Rejected, ToolStatus::Ok];
    assert_eq!(statuses, expected, "{results:?}");
}

#[tokio::test]
async fn exec_follows_the_rule_of_a_command() {
    let (_tmp, root) = dump();
    let paths = with_commands(&root);
    let (_, results) = write(&root, &exec(), &paths, &Decision::Allow).await;
    let [(free, _), (locked, why)] = results.as_slice() else {
        unreachable!("{results:?}")
    };
    assert_eq!(*free, ToolStatus::Ok, "{results:?}");
    assert_eq!(*locked, ToolStatus::Rejected, "{results:?}");
    let command = "on vendor support and locked: Catalogs/Склады/Commands/Печать.";
    assert!(why.contains(command), "{why}");
    assert!(!root.join(paths[1]).exists());

    let roots = naparnik_core::onec::detect(&root);
    let tool = MetadataObject::new(roots.detection.roots().to_vec());
    let ctx = ToolContext::new(root.clone(), root);
    let output = tool.run(json!({"name": "Справочник.Склады"}), &ctx).await;
    let state = "Vendor support: may be changed, but some of its parts";
    assert!(output.text.contains(state), "{}", output.text);
}

#[tokio::test]
async fn exec_refuses_what_it_is_not_sure_about() {
    let (_tmp, root) = dump();
    let [_, module] = with_commands(&root);
    let editable = "Catalogs/Склады.xml";
    let before = fs::read_to_string(root.join(editable)).unwrap();
    let cut = before.replace("</MetaDataObject>", "");
    let parts = "also describes parts of it that are on vendor support and locked";
    let unknown = "is missing, damaged, longer than 16 MiB or about another object";
    let lost = "Catalogs/Нет/Ext/ObjectModule.bsl";
    for (text, path, why, name) in [
        (&before, editable, parts, "Catalogs/Склады."),
        (&cut, module, unknown, "Catalogs/Склады/Commands/Печать."),
        (&before, lost, unknown, "Catalogs/Нет."),
    ] {
        fs::write(root.join(editable), text).unwrap();
        let (questions, results) = write(&root, &exec(), &[path], &Decision::Allow).await;
        assert!(questions.is_empty(), "{questions:?}");
        assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
        for part in [why, name, "interactive session"] {
            assert!(results[0].1.contains(part), "{part}: {results:?}");
        }
        assert_eq!(&fs::read_to_string(root.join(editable)).unwrap(), text);
    }
}

/// A support file of the other format would be read too: it is asked about like the one there is,
/// and it does not unlock anything once it is there.
#[tokio::test]
async fn a_support_file_of_the_other_format_unlocks_nothing() {
    let bin = "src/Ext/ParentConfigurations.bin";
    let module = "src/Catalogs/Товары/ObjectModule.bsl";
    let paths = [bin, "src/Configuration/Configuration.distr", module];
    let (_tmp, root) = edt_project();
    let (questions, results) = write(&root, &exec(), &paths, &Decision::Allow).await;
    assert!(questions.is_empty(), "{questions:?}");
    for (path, (status, why)) in paths.iter().zip(&results) {
        assert_eq!(*status, ToolStatus::Rejected, "{path}: {why}");
    }
    assert!(results[0].1.contains("lift the locks"), "{results:?}");
    assert!(!root.join(bin).exists());

    // The user lets it be written; the content is no support file.
    let setup = Setup::new(PermissionMode::FullAuto);
    let paths = [bin, module];
    let (questions, results) = write(&root, &setup, &paths, &Decision::Allow).await;
    let reasons: Vec<&str> = questions
        .iter()
        .map(|(reason, _)| reason.as_str())
        .collect();
    let [of_file, of_module] = reasons.as_slice() else {
        unreachable!("{questions:?}")
    };
    assert!(
        of_file.contains(&format!("может снять замки: {bin}.")),
        "{of_file}"
    );
    let locked = "на замке: src/Catalogs/Товары.";
    assert!(of_module.contains(locked), "{of_module}");
    assert_eq!(results[1].0, ToolStatus::Ok, "{results:?}");
    let other = "src/Catalogs/Товары/ManagerModule.bsl";
    let (_, results) = write(&root, &exec(), &[other], &Decision::Allow).await;
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
}

/// Windows opens the locked files by these names too.
#[cfg(windows)]
#[tokio::test]
async fn another_spelling_of_a_locked_file_is_the_same_file() {
    let (_tmp, root) = dump();
    fs::create_dir_all(root.join(LOCKED_FILE).parent().unwrap()).unwrap();
    let locked = "locked: Catalogs/Товары.";
    let support = "lift the locks: Ext/ParentConfigurations.bin.";
    for (path, why) in [
        ("Catalogs/Товары.xml.", locked),
        ("Catalogs/Товары.xml ", locked),
        ("Catalogs/Товары.xml::$DATA", locked),
        ("Catalogs./Товары/Ext/ObjectModule.bsl", locked),
        (r"catalogs\Товары.\Ext\ObjectModule.bsl.", locked),
        ("Ext/ParentConfigurations.bin.", support),
    ] {
        let (_, results) = write(&root, &exec(), &[path], &Decision::Allow).await;
        assert_eq!(results[0].0, ToolStatus::Rejected, "{path}: {results:?}");
        assert!(results[0].1.contains(why), "{path}: {results:?}");
    }
}

#[tokio::test]
async fn an_unreadable_support_file_opens_nothing() {
    let good = support(&[&[(1, CONFIGURATION), (1, LOCKED), (1, EDITABLE)]]);
    let cut = &good[..good.len() - 1];
    let garbage = format!("{cut},x}}");
    for text in [cut, garbage.as_str(), "", "{6,0,0,x}"] {
        let (_tmp, root) = dump();
        fs::write(root.join(SUPPORT_FILE), text).unwrap();
        let (questions, results) = write(&root, &exec(), &[LOCKED_FILE], &Decision::Allow).await;
        assert!(questions.is_empty(), "{questions:?}");
        assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
        for part in [
            "cannot be read",
            "Catalogs/Товары.",
            "interactive session",
            "support = \"off\"",
        ] {
            assert!(results[0].1.contains(part), "{part}: {results:?}");
        }
        assert!(!root.join(LOCKED_FILE).exists());

        let setup = Setup::new(PermissionMode::FullAuto);
        let (questions, results) = write(&root, &setup, &[LOCKED_FILE], &Decision::Allow).await;
        let [(reason, always)] = questions.as_slice() else {
            unreachable!("{questions:?}")
        };
        assert!(reason.contains("не удалось прочитать"), "{reason}");
        assert!(!always);
        assert_eq!(results[0].0, ToolStatus::Ok, "{results:?}");
    }
}

#[tokio::test]
async fn no_support_file_is_no_question() {
    let (_tmp, root) = dump();
    fs::rename(root.join(SUPPORT_FILE), root.join("other.bin")).unwrap();
    let (questions, results) = write(&root, &exec(), &[LOCKED_FILE], &Decision::Allow).await;
    assert!(questions.is_empty(), "{questions:?}");
    assert_eq!(results[0].0, ToolStatus::Ok, "{results:?}");
}

#[tokio::test]
async fn the_check_can_be_switched_off() {
    let (_tmp, root) = dump();
    let setup = Setup {
        support: SupportMode::Off,
        non_interactive: true,
        ..Setup::new(PermissionMode::AutoEdit)
    };
    let (questions, results) = write(&root, &setup, &[LOCKED_FILE], &Decision::Allow).await;
    assert!(questions.is_empty());
    assert_eq!(results[0].0, ToolStatus::Ok, "{results:?}");
}

#[tokio::test]
async fn metadata_object_shows_the_support() {
    for (_tmp, root) in [dump(), edt_project()] {
        let roots = naparnik_core::onec::detect(&root)
            .detection
            .roots()
            .to_vec();
        let tool = MetadataObject::new(roots);
        let ctx = ToolContext::new(root.clone(), root);
        for (name, state) in [
            ("Справочник.Товары", "Vendor support: locked; change it"),
            (
                "Справочник.Склады",
                "Vendor support: on support, may be changed",
            ),
        ] {
            let output = tool.run(json!({"name": name}), &ctx).await;
            assert!(output.text.contains(state), "{}", output.text);
        }
    }
}

#[tokio::test]
async fn exec_refuses_a_locked_object_of_an_edt_project() {
    let (_tmp, root) = edt_project();
    let setup = Setup {
        non_interactive: true,
        ..Setup::new(PermissionMode::FullAuto)
    };
    let path = "src/Catalogs/Товары/ObjectModule.bsl";
    let no = Decision::Deny { comment: None };
    let (questions, results) = write(&root, &setup, &[path], &no).await;
    assert!(questions.is_empty(), "{questions:?}");
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
    let why = "on vendor support and locked: src/Catalogs/Товары.";
    assert!(results[0].1.contains(why), "{results:?}");
    assert!(!root.join(path).exists());
}

#[tokio::test]
async fn a_locked_object_of_an_edt_project_is_asked_about() {
    let (_tmp, root) = edt_project();
    let setup = Setup::new(PermissionMode::FullAuto);
    let paths = [
        "src/Catalogs/Склады/ObjectModule.bsl",
        "src/Catalogs/Товары/ObjectModule.bsl",
    ];
    let (questions, results) = write(&root, &setup, &paths, &Decision::Allow).await;
    let [(reason, _)] = questions.as_slice() else {
        unreachable!("{questions:?}")
    };
    assert!(
        reason.contains("на замке: src/Catalogs/Товары."),
        "{reason}"
    );
    for (status, text) in results {
        assert_eq!(status, ToolStatus::Ok, "{text}");
    }
}
