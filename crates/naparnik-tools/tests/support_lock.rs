#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Edits of objects on vendor support through the engine, with the real file tools.

mod common;
#[path = "support_lock/shared.rs"]
mod shared;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use naparnik_api::{Budget, BudgetLimits, OutgoingContent, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules, SupportMode};
use naparnik_core::engine::{Engine, EngineConfig};
use naparnik_core::onec::support::{ObjectSupport, SupportLock};
use naparnik_core::permissions::{Confirmations, PermissionPolicy};
use naparnik_core::protocol::{Decision, Event, Op, Risk};
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use naparnik_tools::onec::MetadataObject;
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(20);
const CONFIGURATION: &str = "00000000-0000-4000-8000-000000000001";
const LOCKED: &str = "00000000-0000-4000-8000-000000000002";
const EDITABLE: &str = "00000000-0000-4000-8000-000000000003";

/// A dump with the locked catalog `Товары` and the editable one `Склады`.
fn dump() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(tmp.path()).unwrap();
    dump_at(&root);
    (tmp, root)
}

fn dump_at(root: &Path) {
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
    support: Arc<SupportLock>,
    added: Option<PathBuf>,
    non_interactive: bool,
    interrupt_after_patch: bool,
}

impl Setup {
    fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            confirmations: Confirmations::Normal,
            rules: PermissionRules::default(),
            support: Arc::new(SupportLock::new(SupportMode::Ask)),
            added: None,
            non_interactive: false,
            interrupt_after_patch: false,
        }
    }
}

/// What the user was asked: the reason and whether "always" was offered.
type Question = (String, bool);

const PATCH: &str = "apply_patch";

/// An edit by a patch, which is there once the file `stored` is.
struct Patch {
    pause: bool,
    stored: &'static str,
    files: Vec<&'static str>,
    apply: Box<dyn Fn(&Path) + Send + Sync>,
}

impl Patch {
    /// One that is there from the start.
    fn ready(file: &'static str, apply: impl Fn(&Path) + Send + Sync + 'static) -> Self {
        Self {
            pause: false,
            stored: "Configuration.xml",
            files: vec![file],
            apply: Box::new(apply),
        }
    }

    fn is_stored(&self, ctx: &ToolContext) -> bool {
        ctx.cwd.join(self.stored).exists()
    }
}

#[async_trait]
impl Tool for Patch {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: PATCH.to_owned(),
            description: "d".to_owned(),
            parameters: json!({"type": "object"}),
        }
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        Risk::Edit
    }

    fn summary(&self, _: &Value, _: &ToolContext) -> String {
        PATCH.to_owned()
    }

    fn paths(&self, _: &Value, ctx: &ToolContext) -> Vec<PathAccess> {
        let files = self.files.iter().filter(|_| self.is_stored(ctx));
        files.map(|file| PathAccess::Write(file.into())).collect()
    }

    fn waits_for_earlier(&self, _: &Value, ctx: &ToolContext) -> bool {
        !self.is_stored(ctx)
    }

    async fn precheck(&self, _: &Value, ctx: &ToolContext) -> Option<ToolOutput> {
        (!self.is_stored(ctx)).then(|| ToolOutput::error("no patch"))
    }

    async fn run(&self, _: Value, ctx: &ToolContext) -> ToolOutput {
        (self.apply)(&ctx.cwd);
        if self.pause {
            ctx.emit(Event::Notice {
                message: common::WAITING.into(),
            });
            return std::future::pending().await;
        }
        ToolOutput::ok("applied")
    }
}

/// The questions of a turn and the results of its calls.
type Outcome = (Vec<Question>, Vec<(ToolStatus, String)>);

/// One turn that writes the new files `paths` in one message; every question gets `decision`.
async fn write(root: &Path, setup: &Setup, paths: &[&str], decision: &Decision) -> Outcome {
    turn(root, setup, None, paths, decision).await
}

/// [`write`], where the path [`PATCH`] is a call of `patch` instead.
#[allow(clippy::panic)] // test helper: panicking fails the test
async fn turn(
    root: &Path,
    setup: &Setup,
    patch: Option<Patch>,
    paths: &[&str],
    decision: &Decision,
) -> Outcome {
    let mut tools = ToolRegistry::new();
    naparnik_tools::register_all(&mut tools).unwrap();
    let paused = patch.as_ref().is_some_and(|patch| patch.pause);
    if let Some(patch) = patch {
        tools.register(Arc::new(patch)).unwrap();
    }
    let args: Vec<(String, &str, String)> = (0..)
        .zip(paths)
        .map(|(n, path): (usize, _)| {
            let args = json!({"path": path, "content": "x"});
            let tool = if *path == PATCH { PATCH } else { "write_file" };
            (format!("w{n}"), tool, args.to_string())
        })
        .collect();
    let calls: Vec<(&str, &str, &str)> = args
        .iter()
        .map(|(id, tool, args)| (id.as_str(), *tool, args.as_str()))
        .collect();
    let reply = if paused {
        SseBuilder::new().tool_message("t1", "a1", "w0", PATCH, "rejected", None)
    } else if setup.interrupt_after_patch {
        SseBuilder::new().tool_message("t1", "a1", "w0", PATCH, "ok", Some("applied"))
    } else {
        SseBuilder::new()
            .assistant_start("a2", "t1")
            .assistant_final("a2", "t1", "Готово.", &[], "stop", None)
    };
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", &calls, "tool_calls", None),
        )
        .expect_send(reply)
        .always_budget(Ok(Budget {
            limits: BudgetLimits::default(),
        }));
    let mut policy = PermissionPolicy::new(setup.mode, &setup.rules, root, Vec::new())
        .unwrap()
        .with_confirmations(setup.confirmations);
    if let Some(dir) = &setup.added {
        policy.add_root(dir, None, &[]).unwrap();
    }
    let mut config = EngineConfig::new(root.to_path_buf(), root.to_path_buf());
    let mut facts =
        naparnik_core::preamble::PreambleFacts::detect(root, root, setup.mode, tools.names());
    facts.onec_roots = naparnik_core::onec::detect(root).detection.roots().to_vec();
    config.preamble = naparnik_core::engine::PreambleSource::Build {
        facts: Box::new(facts),
        files: Vec::new(),
    };
    config.session_id = "s1".to_owned();
    config.non_interactive = setup.non_interactive;
    config.support = Arc::clone(&setup.support);
    if setup.interrupt_after_patch {
        config.hooks = Some(Arc::new(common::AfterTool(PATCH)));
    }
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
            Event::Notice { message } if message == common::WAITING => send(Op::Interrupt),
            Event::TurnInterrupted if paused || setup.interrupt_after_patch => break,
            Event::TurnCompleted { .. } if !setup.interrupt_after_patch => break,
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
        support: Arc::new(SupportLock::new(SupportMode::Deny)),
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

const LOCK: &str = "on vendor support and locked: Catalogs/Товары.";

fn assert_one_catalog(outcome: &Outcome, name: &str) {
    let (questions, results) = outcome;
    let [(reason, false)] = questions.as_slice() else {
        unreachable!("{questions:?}")
    };
    assert!(reason.contains(&format!("на замке: {name}.")), "{reason}");
    assert_eq!(reason.matches("Catalogs/Товары").count(), 1, "{reason}");
    assert_eq!(results.len(), 2);
    for (status, text) in results {
        assert_eq!(*status, ToolStatus::Ok, "{text}");
    }
}

#[tokio::test]
async fn one_question_for_a_dump_and_its_link() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().canonicalize().unwrap();
    dump_at(&project.join("src"));
    naparnik_testkit::link_dir(&tmp.path().join("src"), &tmp.path().join("cf")).unwrap();
    let setup = Setup::new(PermissionMode::AutoEdit);
    let paths = [
        "cf/Catalogs/Товары/Ext/ObjectModule.bsl",
        "src/Catalogs/Товары/Ext/ManagerModule.bsl",
    ];
    let outcome = write(&project, &setup, &paths, &Decision::Allow).await;
    assert_one_catalog(&outcome, "src/Catalogs/Товары");
    assert!(project.join("src").join(LOCKED_FILE).exists());
}

#[tokio::test]
async fn one_question_for_a_dump_in_an_added_directory() {
    let project = tempfile::tempdir().unwrap();
    let (_tmp, root) = dump();
    let dir = naparnik_core::permissions::shown_root(&root);
    let setup = Setup {
        added: Some(root),
        ..Setup::new(PermissionMode::AutoEdit)
    };
    let module = format!("{dir}/{LOCKED_FILE}");
    let manager = format!("{dir}/Catalogs/Товары/Ext/ManagerModule.bsl");
    let paths = [module.as_str(), manager.as_str()];
    let outcome = write(project.path(), &setup, &paths, &Decision::Allow).await;
    assert_one_catalog(&outcome, &format!("{dir}/Catalogs/Товары"));
}

#[cfg(unix)]
fn link_modules(root: &Path) -> PathBuf {
    let modules = root.join("Catalogs/Товары/Ext");
    let shared = root.join("shared");
    fs::rename(&modules, &shared).unwrap();
    std::os::unix::fs::symlink("../../shared", modules).unwrap();
    shared
}

#[cfg(unix)]
#[tokio::test]
async fn exec_checks_the_catalog_of_a_linked_module_directory() {
    let (_tmp, root) = dump();
    let shared = link_modules(&root);

    let (questions, results) = write(&root, &exec(), &[LOCKED_FILE], &Decision::Allow).await;
    assert!(questions.is_empty());
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
    assert!(results[0].1.contains(LOCK), "{results:?}");
    assert!(!shared.join("ObjectModule.bsl").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn each_link_to_the_modules_identifies_the_catalog() {
    let (_tmp, root) = dump();
    let shared = link_modules(&root);
    std::os::unix::fs::symlink("Catalogs/Товары", root.join("goods")).unwrap();
    std::os::unix::fs::symlink(root.join("Catalogs/Товары/Ext"), root.join("modules")).unwrap();
    std::os::unix::fs::symlink("goods/Ext", root.join("a")).unwrap();
    let paths = [
        "goods/Ext/ObjectModule.bsl",
        "modules/ObjectModule.bsl",
        "a/ObjectModule.bsl",
    ];
    let (_, results) = write(&root, &exec(), &paths, &Decision::Allow).await;
    assert_eq!(results.len(), paths.len());
    for (status, reason) in results {
        assert_eq!(status, ToolStatus::Rejected, "{reason}");
        assert!(reason.contains(LOCK), "{reason}");
    }
    assert!(!shared.join("ObjectModule.bsl").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn support_sources_are_named_by_their_place_in_the_dump() {
    for ((_tmp, root), name) in [
        (dump(), SUPPORT_FILE),
        (edt_project(), "src/Configuration/Configuration.distr"),
    ] {
        let path = root.join(name);
        let source = root.join("state.bin");
        fs::rename(&path, &source).unwrap();
        std::os::unix::fs::symlink(source, path).unwrap();
        let setup = Setup::new(PermissionMode::FullAuto);
        let mut patch = Patch::ready("state.bin", |_| {});
        patch.stored = name;
        let (questions, _) = turn(&root, &setup, Some(patch), &[PATCH], &Decision::Allow).await;
        assert_eq!(questions.len(), 1, "{questions:?}");
        assert!(questions[0].0.contains(name), "{questions:?}");
    }
}

const SHARED_FILE: &str = "shared/ParentConfigurations.bin";

fn share_support(dir: &Path, dump: &Path) {
    let shared = dir.join("shared");
    let ext = dump.join("Ext");
    fs::rename(&ext, &shared).unwrap();
    naparnik_testkit::link_dir(&shared, &ext).unwrap();
}

async fn assert_refused(root: &Path, setup: &Setup, target: &str, name: &str) {
    let (questions, results) = write(root, setup, &[target], &Decision::Allow).await;
    assert!(questions.is_empty());
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
    assert!(results[0].1.contains(name), "{results:?}");
}

#[tokio::test]
async fn exec_keeps_the_support_file_in_a_shared_directory() {
    let (tmp, root) = dump();
    share_support(tmp.path(), tmp.path());
    let source = root.join(SHARED_FILE);
    let original = fs::read(&source).unwrap();
    assert_refused(&root, &exec(), SHARED_FILE, SUPPORT_FILE).await;
    assert_eq!(fs::read(&source).unwrap(), original);
    fs::rename(&source, root.join("saved.bin")).unwrap();
    assert_refused(&root, &exec(), SHARED_FILE, SUPPORT_FILE).await;
    assert!(!source.exists());
}

#[tokio::test]
async fn exec_uses_nested_dumps_in_the_project_and_in_added_directories() {
    for added in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        let nested = tmp.path().join("src").join("cf");
        dump_at(&nested);
        share_support(tmp.path(), &nested);
        let source = dir.join(SHARED_FILE);
        let original = fs::read(&source).unwrap();
        let mut setup = exec();
        let (root, target) = if added {
            setup.added = Some(dir);
            (
                project.path(),
                naparnik_core::permissions::shown_root(&source),
            )
        } else {
            (dir.as_path(), SHARED_FILE.to_owned())
        };
        assert_refused(root, &setup, &target, &format!("src/cf/{SUPPORT_FILE}")).await;
        assert_eq!(fs::read(&source).unwrap(), original);
    }
}

async fn assert_support_question(root: &Path, target: &str, name: &str) {
    let setup = Setup::new(PermissionMode::FullAuto);
    let deny = Decision::Deny { comment: None };
    let (questions, results) = write(root, &setup, &[target], &deny).await;
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert_eq!(questions[0].0.matches(name).count(), 1, "{questions:?}");
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
    assert!(!root.join(target).exists());
}

#[tokio::test]
async fn a_question_names_the_support_file_once_before_the_dump_exists() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::create_dir(root.join("sources")).unwrap();
    naparnik_testkit::link_dir(&tmp.path().join("sources"), &tmp.path().join("alias")).unwrap();
    let target = format!("alias/new/{SUPPORT_FILE}");
    assert_support_question(&root, &target, SUPPORT_FILE).await;
    assert!(!root.join("sources/new").exists());
}

#[tokio::test]
async fn a_new_support_source_is_named_by_its_place_in_the_dump() {
    let (tmp, root) = dump();
    fs::rename(root.join("Ext"), root.join("saved")).unwrap();
    naparnik_testkit::link_dir(&tmp.path().join("shared"), &tmp.path().join("Ext")).unwrap();
    assert_support_question(&root, SHARED_FILE, SUPPORT_FILE).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_new_support_file_follows_the_names_in_the_dump() {
    use std::os::unix::fs::symlink;

    let (_tmp, root) = dump();
    fs::rename(root.join(SUPPORT_FILE), root.join("saved.bin")).unwrap();
    symlink("../a.bin", root.join(SUPPORT_FILE)).unwrap();
    symlink("b.bin", root.join("a.bin")).unwrap();
    assert_support_question(&root, "b.bin", SUPPORT_FILE).await;
}

#[tokio::test]
async fn a_new_distribution_file_uses_the_edt_spelling() {
    let (tmp, root) = edt_project();
    let shared = tmp.path().join("shared");
    let configuration = tmp.path().join("src").join("Configuration");
    fs::rename(&configuration, &shared).unwrap();
    naparnik_testkit::link_dir(&shared, &configuration).unwrap();
    fs::rename(shared.join("Configuration.distr"), root.join("saved")).unwrap();
    let rules = support(&[&[(1, CONFIGURATION), (0, LOCKED)]]);
    fs::write(shared.join("ParentConfigurations.bin"), rules).unwrap();
    assert_support_question(
        &root,
        "shared/configuration.distr",
        "src/Configuration/Configuration.distr",
    )
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn the_catalog_owns_its_shared_form_directory() {
    let (_tmp, root) = dump();
    let shared = link_modules(&root);
    fs::create_dir(shared.join("Form")).unwrap();
    std::os::unix::fs::symlink("Catalogs/Товары/Ext/Form", root.join("form")).unwrap();
    let setup = Setup::new(PermissionMode::AutoEdit);
    let (questions, _) = write(&root, &setup, &["form/Module.bsl"], &Decision::Allow).await;
    assert_eq!(questions.len(), 1, "{questions:?}");
    assert!(questions[0].0.contains("Catalogs/Товары"), "{questions:?}");
    assert!(shared.join("Form/Module.bsl").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn the_parent_of_a_linked_directory_is_the_parent_at_its_destination() {
    let (_tmp, root) = dump();
    let shared = root.join("shared/sub");
    fs::create_dir_all(&shared).unwrap();
    std::os::unix::fs::symlink(shared, root.join("Catalogs/Товары/Ext/data")).unwrap();
    let path = "Catalogs/Товары/Ext/data/../note.txt";
    let (_, results) = write(&root, &exec(), &[path], &Decision::Allow).await;
    assert_eq!(results[0].0, ToolStatus::Ok, "{results:?}");
    assert!(root.join("shared/note.txt").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn approval_for_linked_modules_also_applies_in_the_agent_copy() {
    let (_tmp, root) = dump();
    let (_other, copy) = dump();
    let (project_files, copy_files) = (link_modules(&root), link_modules(&copy));
    let paths = [LOCKED_FILE, "Catalogs/Товары/Ext/ManagerModule.bsl"];
    let setup = Setup::new(PermissionMode::AutoEdit);
    let outcome = write(&root, &setup, &paths, &Decision::Allow).await;
    assert_one_catalog(&outcome, "Catalogs/Товары");
    let (questions, results) = write(&copy, &setup, &paths, &Decision::Allow).await;
    assert!(questions.is_empty(), "{questions:?}");
    assert!(results.iter().all(|(status, _)| *status == ToolStatus::Ok));
    for dir in [project_files, copy_files] {
        assert!(dir.join("ObjectModule.bsl").exists());
        assert!(dir.join("ManagerModule.bsl").exists());
    }
}

/// All calls of a message are decided before any of them runs, when there is no patch yet.
#[tokio::test]
async fn a_patch_is_checked_when_it_is_applied() {
    let patch = || Patch {
        pause: false,
        stored: "a.patch",
        files: vec![LOCKED_FILE],
        apply: Box::new(|root| fs::write(root.join(LOCKED_FILE), "x").unwrap()),
    };
    let auto = || Setup::new(PermissionMode::FullAuto);
    let by_rule = Setup {
        rules: PermissionRules {
            deny: vec![format!("{PATCH}({LOCKED_FILE})")],
            ..PermissionRules::default()
        },
        ..auto()
    };
    let no = Decision::Deny { comment: None };
    for (setup, decision, asked, refused) in [
        (exec(), Decision::Allow, 0, Some(LOCK)),
        (auto(), no, 1, Some(LOCK)),
        (auto(), Decision::Allow, 1, None),
        (by_rule, Decision::Allow, 0, Some("denied by the rule")),
    ] {
        let (_tmp, root) = dump();
        let paths = ["a.patch", PATCH];
        let (questions, results) = turn(&root, &setup, Some(patch()), &paths, &decision).await;
        assert_eq!(questions.len(), asked, "{questions:?}");
        let (status, text) = &results[1];
        let expected = refused.map_or(ToolStatus::Ok, |_| ToolStatus::Rejected);
        assert_eq!(*status, expected, "{text}");
        assert!(text.contains(refused.unwrap_or_default()), "{text}");
        assert_eq!(root.join(LOCKED_FILE).exists(), refused.is_none());
    }

    // Nobody is asked about a patch that does not come.
    let (_tmp, root) = dump();
    let setup = Setup::new(PermissionMode::Ask);
    let decision = Decision::Allow;
    let (questions, results) = turn(&root, &setup, Some(patch()), &[PATCH], &decision).await;
    assert!(questions.is_empty(), "{questions:?}");
    assert_eq!(results, [(ToolStatus::Error, "no patch".to_owned())]);
}

/// A link that an earlier call of the message has brought leads the write to another file.
#[cfg(unix)]
#[tokio::test]
async fn a_file_is_checked_again_right_before_it_is_written() {
    let link = |target: PathBuf| {
        Patch::ready("notes/m", move |root| {
            fs::create_dir(root.join("notes")).unwrap();
            std::os::unix::fs::symlink(&target, root.join("notes/m")).unwrap();
        })
    };
    let into_object = || link("../Catalogs/Товары/Ext".into());
    let paths = [PATCH, "notes/m/ManagerModule.bsl"];
    let written = "Catalogs/Товары/Ext/ManagerModule.bsl";
    let allow = Decision::Allow;

    let (_tmp, root) = dump();
    let (_, results) = turn(&root, &exec(), Some(into_object()), &paths, &allow).await;
    assert_eq!(results[0].0, ToolStatus::Ok, "{results:?}");
    assert_eq!(results[1].0, ToolStatus::Rejected, "{results:?}");
    assert!(results[1].1.contains(LOCK), "{results:?}");
    assert!(!root.join(written).exists());

    let (_tmp, root) = dump();
    let setup = Setup::new(PermissionMode::FullAuto);
    let (questions, results) = turn(&root, &setup, Some(into_object()), &paths, &allow).await;
    let [(reason, always)] = questions.as_slice() else {
        unreachable!("{questions:?}")
    };
    assert!(reason.contains("на замке: Catalogs/Товары."), "{reason}");
    assert!(!always);
    assert_eq!(results[1].0, ToolStatus::Ok, "{results:?}");
    assert!(root.join(written).exists());

    // The other rules of the policy see the file it is now too.
    let (_tmp, root) = dump();
    let outside = tempfile::tempdir().unwrap();
    let link = link(outside.path().to_owned());
    let (_, results) = turn(&root, &exec(), Some(link), &paths, &allow).await;
    assert_eq!(results[1].0, ToolStatus::Rejected, "{results:?}");
    assert!(!outside.path().join("ManagerModule.bsl").exists());
}

/// Lock the object while keeping the file's size and time.
fn lock_catalog() -> Patch {
    Patch::ready(SUPPORT_FILE, |root| {
        let path = root.join(SUPPORT_FILE);
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let before = fs::read_to_string(&path).unwrap();
        let after = before.replace(&format!(",1,0,{EDITABLE}"), &format!(",0,0,{EDITABLE}"));
        assert_ne!(after, before);
        fs::write(&path, after).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap();
    })
}

#[tokio::test]
async fn interrupting_after_tool_refreshes_the_cached_support_state() {
    let (_tmp, root) = dump();
    let setup = Setup {
        interrupt_after_patch: true,
        ..Setup::new(PermissionMode::FullAuto)
    };
    let file = root.join("Catalogs/Склады.xml");
    let state = || setup.support.object(&file);
    assert_eq!(state(), Some(ObjectSupport::Editable));
    let patch = Some(lock_catalog());
    let (_, results) = turn(&root, &setup, patch, &[PATCH], &Decision::Allow).await;
    assert_eq!(results[0].0, ToolStatus::Ok);
    assert_eq!(state(), Some(ObjectSupport::Locked));
}

#[tokio::test]
async fn a_patch_refreshes_support_as_soon_as_the_turn_is_interrupted() {
    let (_tmp, root) = dump();
    let setup = Setup::new(PermissionMode::FullAuto);
    let file = root.join("Catalogs/Склады.xml");
    let state = || setup.support.object(&file);
    assert_eq!(state(), Some(ObjectSupport::Editable));
    let mut patch = lock_catalog();
    patch.pause = true;
    let (_, results) = turn(&root, &setup, Some(patch), &[PATCH], &Decision::Allow).await;
    assert_eq!(results[0].0, ToolStatus::Rejected);
    assert_eq!(state(), Some(ObjectSupport::Locked));
}

#[tokio::test]
async fn the_support_state_is_read_again_right_before_an_edit() {
    let lock = lock_catalog();
    let (_tmp, root) = dump();
    let setup = Setup::new(PermissionMode::FullAuto);
    let paths = [PATCH, "Catalogs/Склады/Ext/ObjectModule.bsl"];
    let (questions, results) = turn(&root, &setup, Some(lock), &paths, &Decision::Allow).await;
    let [(of_file, _), (of_module, _)] = questions.as_slice() else {
        unreachable!("{questions:?}")
    };
    assert!(of_file.contains("может снять замки"), "{of_file}");
    let locked = "на замке: Catalogs/Склады.";
    assert!(of_module.contains(locked), "{of_module}");
    assert_eq!(results[1].0, ToolStatus::Ok, "{results:?}");
}

#[tokio::test]
async fn a_shared_directory_names_the_locked_catalog_in_the_question() {
    let (tmp, root) = dump();
    let shared = tmp.path().join("shared");
    fs::create_dir_all(shared.join("Ext")).unwrap();
    let catalogs = tmp.path().join("Catalogs");
    for (source, name) in [("Склады", "StockLocations"), ("Товары", "Products")] {
        let xml = fs::read_to_string(catalogs.join(format!("{source}.xml"))).unwrap();
        let dir = catalogs.join(name);
        naparnik_testkit::link_dir(&shared, &dir).unwrap();
        fs::write(dir.with_extension("xml"), xml.replace(source, name)).unwrap();
    }
    let module = "Catalogs/StockLocations/Ext/Module.bsl";
    assert_support_question(&root, module, "Catalogs/Products").await;
    assert_support_question(&root, "shared/Ext/Real.bsl", "Catalogs/Products").await;
    #[cfg(windows)]
    {
        let short = catalog_alias(&catalogs);
        let module = format!("{short}/Ext/Module.bsl");
        assert_support_question(&root, &module, "Catalogs/Products").await;
    }
}

#[tokio::test]
async fn a_shared_directory_has_an_owner_in_each_collection() {
    let (tmp, root) = dump();
    let catalogs = tmp.path().join("Catalogs");
    let stock = catalogs.join("Склады");
    fs::rename(catalogs.join("Товары"), tmp.path().join("original")).unwrap();
    naparnik_testkit::link_dir(&stock, &catalogs.join("Товары")).unwrap();
    let module = "Catalogs/Склады/Ext/Module.bsl";
    assert_support_question(&root, module, "Catalogs/Товары").await;
    let reports = tmp.path().join("Reports");
    fs::create_dir(&reports).unwrap();
    naparnik_testkit::link_dir(&stock, &reports.join("Sales")).unwrap();
    let xml = fs::read_to_string(catalogs.join("Склады.xml")).unwrap();
    let xml = xml.replace("Catalog", "Report").replace("Склады", "Sales");
    fs::write(reports.join("Sales.xml"), xml).unwrap();
    assert_support_question(&root, "Reports/Sales/Ext/Other.bsl", "Catalogs/Товары").await;
}

#[tokio::test]
async fn a_linked_collection_keeps_the_names_of_both_catalogs() {
    let (tmp, root) = dump();
    let project = tmp.path();
    let objects = project.join("objects");
    let shared = project.join("shared");
    fs::rename(project.join("Catalogs"), &objects).unwrap();
    naparnik_testkit::link_dir(&objects, &project.join("Catalogs")).unwrap();
    for name in ["Склады", "Товары"] {
        fs::rename(objects.join(name), project.join(name)).unwrap();
    }
    fs::create_dir_all(shared.join("Ext")).unwrap();
    for name in ["Склады", "Товары"] {
        naparnik_testkit::link_dir(&shared, &objects.join(name)).unwrap();
    }
    let path = "Catalogs/Склады/Ext/Module.bsl";
    assert_support_question(&root, path, "Catalogs/Товары").await;
}

#[cfg(unix)]
#[tokio::test]
async fn both_names_of_a_restricted_collection_report_the_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let dump = root.join("dump");
    dump_at(&dump);
    let catalogs = root.join("shared/Catalogs");
    fs::create_dir(root.join("shared")).unwrap();
    fs::rename(dump.join("Catalogs"), &catalogs).unwrap();
    symlink(&catalogs, dump.join("Catalogs")).unwrap();
    let common = root.join("objects");
    fs::create_dir_all(common.join("Ext")).unwrap();
    for name in ["Склады", "Товары"] {
        fs::rename(catalogs.join(name), root.join(name)).unwrap();
        symlink(&common, catalogs.join(name)).unwrap();
    }
    fs::set_permissions(&catalogs, PermissionsExt::from_mode(0o311)).unwrap();
    if catalogs.read_dir().is_ok() {
        fs::set_permissions(&catalogs, PermissionsExt::from_mode(0o700)).unwrap();
        return;
    }
    for dir in ["dump", "shared"] {
        let path = format!("{dir}/Catalogs/Склады/Ext/Module.bsl");
        let (_, results) = write(&root, &exec(), &[&path], &Decision::Allow).await;
        fs::set_permissions(&catalogs, PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
        assert!(results[0].1.contains("shared/Catalogs"), "{results:?}");
        assert!(!common.join("Ext/Module.bsl").exists());
        fs::set_permissions(&catalogs, PermissionsExt::from_mode(0o311)).unwrap();
    }
    fs::set_permissions(&catalogs, PermissionsExt::from_mode(0o700)).unwrap();
}

#[tokio::test]
async fn a_shared_ext_directory_belongs_to_both_catalogs() {
    let (tmp, root) = dump();
    let shared = tmp.path().join("modules");
    fs::create_dir(&shared).unwrap();
    for name in ["Склады", "Товары"] {
        let ext = tmp.path().join("Catalogs").join(name).join("Ext");
        fs::rename(&ext, tmp.path().join(name)).unwrap();
        naparnik_testkit::link_dir(&shared, &ext).unwrap();
    }
    for path in ["Catalogs/Склады/Ext/Module.bsl", "modules/Module.bsl"] {
        assert_support_question(&root, path, "Catalogs/Товары").await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn the_real_file_of_a_linked_description_belongs_to_its_catalog() {
    let (_tmp, root) = dump();
    let link = root.join("Catalogs/Товары.xml");
    let real = root.join("description.xml");
    fs::rename(&link, &real).unwrap();
    std::os::unix::fs::symlink(&real, link).unwrap();
    let original = fs::read(&real).unwrap();
    let setup = Setup::new(PermissionMode::FullAuto);
    let deny = Decision::Deny { comment: None };
    for path in ["description.xml", "Catalogs/Товары.xml"] {
        let (questions, results) = write(&root, &setup, &[path], &deny).await;
        assert_eq!(questions.len(), 1, "{questions:?}");
        assert!(questions[0].0.contains("Catalogs/Товары"), "{questions:?}");
        assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
        assert_eq!(fs::read(&real).unwrap(), original);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_write_uses_the_full_link_name_in_a_searchable_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    for (supported, mode, status) in [
        (false, SupportMode::Ask, ToolStatus::Ok),
        (true, SupportMode::Off, ToolStatus::Ok),
        (true, SupportMode::Ask, ToolStatus::Rejected),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        if supported {
            dump_at(&root);
        }
        let dir = root.join("Documents");
        fs::create_dir(&dir).unwrap();
        fs::create_dir_all(root.join("shared/Ext")).unwrap();
        symlink("../shared", dir.join("Project")).unwrap();
        fs::set_permissions(&dir, PermissionsExt::from_mode(0o311)).unwrap();
        let restricted = dir.read_dir().is_err();
        let setup = Setup {
            support: Arc::new(SupportLock::new(mode)),
            ..exec()
        };
        let path = "Documents/Project/Ext/Module.bsl";
        let (_, results) = write(&root, &setup, &[path], &Decision::Allow).await;
        fs::set_permissions(&dir, PermissionsExt::from_mode(0o700)).unwrap();
        assert_eq!(results[0].0, status, "restricted={restricted}, {results:?}");
        assert_eq!(
            root.join("shared/Ext/Module.bsl").exists(),
            status == ToolStatus::Ok
        );
    }
}

/// Use a junction with the same spelling on volumes without native short names.
#[cfg(windows)]
fn catalog_alias(catalogs: &Path) -> &'static str {
    let short = catalogs.join("STOCKL~1");
    let dir = catalogs.join("StockLocations");
    if !short.exists() {
        naparnik_testkit::link_dir(&dir, &short).unwrap();
        let xml = fs::read_to_string(dir.with_extension("xml")).unwrap();
        assert!(!short.with_extension("xml").exists());
        fs::write(
            short.with_extension("xml"),
            xml.replace("StockLocations", "STOCKL~1"),
        )
        .unwrap();
    }
    assert_eq!(short.canonicalize().unwrap(), dir.canonicalize().unwrap());
    "Catalogs/STOCKL~1"
}

#[cfg(windows)]
#[tokio::test]
async fn a_short_directory_name_identifies_the_editable_catalog() {
    for linked in [false, true] {
        check_catalog_name(linked).await;
    }
}

#[cfg(windows)]
async fn check_catalog_name(linked: bool) {
    let (tmp, root) = dump();
    let dir = tmp.path().join("Catalogs").join("StockLocations");
    if linked {
        let shared = tmp.path().join("shared");
        fs::create_dir_all(shared.join("Ext")).unwrap();
        naparnik_testkit::link_dir(&shared, &dir).unwrap();
    } else {
        fs::create_dir_all(dir.join("Ext")).unwrap();
    }
    let xml = fs::read_to_string(root.join("Catalogs/Склады.xml")).unwrap();
    fs::write(
        dir.with_extension("xml"),
        xml.replace("Склады", "StockLocations"),
    )
    .unwrap();
    let names = [
        "Catalogs/stocklocations",
        catalog_alias(dir.parent().unwrap()),
    ];
    for (n, name) in names.iter().enumerate() {
        let module = format!("{name}/Ext/Module{n}.bsl");
        let (_, results) = write(&root, &exec(), &[&module], &Decision::Allow).await;
        assert_eq!(results[0].0, ToolStatus::Ok, "{results:?}");
        assert!(dir.join(format!("Ext/Module{n}.bsl")).is_file());
    }
}

#[cfg(windows)]
#[tokio::test]
async fn the_long_directory_name_is_used_for_a_linked_module() {
    let (tmp, root) = dump();
    let project = tmp.path();
    let collection = project.join("CommonModules");
    let module = collection.join("Stock");
    let shared = project.join("shared");
    fs::create_dir_all(&module).unwrap();
    fs::create_dir(&shared).unwrap();
    naparnik_testkit::link_dir(&shared, &module.join("Ext")).unwrap();
    let short = project.join("COMMON~1");
    // Use the volume's short name where available and a junction with that name elsewhere.
    if !short.exists() {
        naparnik_testkit::link_dir(&collection, &short).unwrap();
    }
    assert_eq!(short.canonicalize().unwrap(), root.join("CommonModules"));
    let path = format!("{}./COMMON~1/Stock/Ext/Module.bsl.", project.display());
    let (_, results) = write(project, &exec(), &[&path], &Decision::Allow).await;
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
    assert!(results[0].1.contains("CommonModules/Stock."), "{results:?}");
    assert!(!shared.join("Module.bsl").exists());
}

/// Windows takes `..` out of the path before it follows the link.
#[cfg(windows)]
#[tokio::test]
async fn dots_after_a_link_do_not_hide_a_locked_object() {
    let (_tmp, root) = dump();
    // As a session has it: under the prefix the path would be changed before the tool sees it.
    let root = PathBuf::from(root.to_str().unwrap().strip_prefix(r"\\?\").unwrap());
    let archive = root.join(r"docs\archive\2024");
    fs::create_dir_all(&archive).unwrap();
    naparnik_testkit::link_dir(&archive, &root.join(r"docs\latest")).unwrap();
    let path = format!("docs/latest/../../{LOCKED_FILE}");
    let (_, results) = write(&root, &exec(), &[&path], &Decision::Allow).await;
    assert_eq!(results[0].0, ToolStatus::Rejected, "{results:?}");
    assert!(results[0].1.contains(LOCK), "{results:?}");
    assert!(!root.join(LOCKED_FILE).exists());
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
        support: Arc::new(SupportLock::new(SupportMode::Off)),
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

#[cfg(unix)]
#[tokio::test]
async fn metadata_object_uses_the_support_file_of_its_dump() {
    for ((_tmp, root), file) in [
        (dump(), SUPPORT_FILE),
        (edt_project(), "src/Configuration/Configuration.distr"),
    ] {
        let roots = naparnik_core::onec::detect(&root);
        let tool = MetadataObject::new(roots.detection.roots().to_vec());
        let ctx = ToolContext::new(root.clone(), root.clone());
        let query = || tool.run(json!({"name": "Справочник.Товары"}), &ctx);
        let text = query().await.text;
        assert!(text.contains("Vendor support: locked"), "{text}");

        let other = tempfile::tempdir().unwrap();
        let path = root.join(file);
        let target = other.path().join(path.file_name().unwrap());
        fs::rename(&path, &target).unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();

        let text = query().await.text;
        assert!(text.contains("Vendor support: unknown"), "{text}");
        assert!(!text.contains("Vendor support: locked"), "{text}");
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
