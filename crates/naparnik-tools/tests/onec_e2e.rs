#![allow(clippy::unwrap_used, clippy::expect_used)]
//! End-to-end on the Configurator fixture: the scripted model calls `metadata_object`,
//! `bsl_outline`, `read_file` and `edit_file` on the object module through the real engine,
//! the real tool registry (with the 1C tools) and the real preamble. The module keeps its
//! UTF-8 BOM and CRLF line ends; the first message carries the 1C section of the preamble.

use std::fs;
use std::path::Path;
use std::time::Duration;

use naparnik_api::{Budget, BudgetLimits, OutgoingContent, ToolContent, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::engine::{Engine, EngineConfig, PreambleSource};
use naparnik_core::onec;
use naparnik_core::permissions::PermissionPolicy;
use naparnik_core::preamble::PreambleFacts;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::fixtures::onec_fixtures;
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::json;

const WAIT: Duration = Duration::from_secs(30);
const MODULE: &str = "Catalogs/Номенклатура/Ext/ObjectModule.bsl";
const OLD_LINE: &str = "\tАртикул = СокрЛП(Артикул);";
const NEW_LINE: &str = "\tАртикул = ВРег(СокрЛП(Артикул));";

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

/// One model round after `start` that calls `name` with `args` (the tool call id is `id`).
fn call(
    start: SseBuilder,
    (uuid, parent): (&str, &str),
    id: &str,
    name: &str,
    args: &serde_json::Value,
) -> SseBuilder {
    let args = args.to_string();
    start.assistant_start(uuid, parent).assistant_final(
        uuid,
        parent,
        "",
        &[(id, name, &args)],
        "tool_calls",
        None,
    )
}

/// The single tool result of the `n`-th sent message.
#[allow(clippy::panic)] // test helper: panicking fails the test
fn result(sent: &[(String, naparnik_api::OutgoingMessage)], n: usize) -> ToolContent {
    let OutgoingContent::ToolResults(results) = &sent[n].1.content else {
        panic!("message {n} is not tool results: {:?}", sent[n].1);
    };
    assert_eq!(results.len(), 1, "{results:?}");
    results[0].clone()
}

#[tokio::test]
#[expect(clippy::too_many_lines)] // gates: existing offender
async fn metadata_object_outline_and_edit_keep_bom_and_crlf() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    copy_tree(&onec_fixtures().join("configurator"), &root);
    let module = root.join(MODULE);
    let before = fs::read(&module).unwrap();
    // The fixture really is BOM + CRLF, otherwise the test proves nothing.
    assert!(before.starts_with(b"\xEF\xBB\xBF"));
    assert!(before.windows(2).any(|w| w == b"\r\n"));

    // Registry and preamble as `naparnik-cli` builds them for a 1C project.
    let detected = onec::detect(&root);
    assert!(detected.detection.has_roots());
    let mut tools = ToolRegistry::new();
    naparnik_tools::register_all(&mut tools).unwrap();
    naparnik_tools::register_onec_tools(&mut tools, detected.detection.roots().to_vec()).unwrap();
    let mode = PermissionMode::AutoEdit;
    let mut facts = PreambleFacts::detect(&root, &root, mode, tools.names());
    facts.onec_roots = detected.detection.roots().to_vec();

    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(call(
            SseBuilder::new().user_echo("u1", None),
            ("a1", "u1"),
            "c1",
            "metadata_object",
            &json!({"name": "Справочник.Номенклатура"}),
        ))
        .expect_send(call(
            SseBuilder::new().tool_message("t1", "a1", "c1", "metadata_object", "ok", None),
            ("a2", "t1"),
            "c2",
            "bsl_outline",
            &json!({"path": MODULE}),
        ))
        .expect_send(call(
            SseBuilder::new().tool_message("t2", "a2", "c2", "bsl_outline", "ok", None),
            ("a3", "t2"),
            "c3",
            "read_file",
            &json!({"path": MODULE}),
        ))
        .expect_send(call(
            SseBuilder::new().tool_message("t3", "a3", "c3", "read_file", "ok", None),
            ("a4", "t3"),
            "c4",
            "edit_file",
            &json!({"path": MODULE, "old_string": OLD_LINE, "new_string": NEW_LINE}),
        ))
        .expect_send(
            SseBuilder::new()
                .tool_message("t4", "a4", "c4", "edit_file", "ok", None)
                .assistant_start("a5", "t4")
                .assistant_final("a5", "t4", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(Budget {
            limits: BudgetLimits::default(),
        }));

    let policy =
        PermissionPolicy::new(mode, &PermissionRules::default(), &root, Vec::new()).unwrap();
    let mut config = EngineConfig::new(root.clone(), root.clone());
    config.session_id = "s1".to_owned();
    config.preamble = PreambleSource::Build {
        facts: Box::new(facts),
        files: Vec::new(),
    };
    let mut engine = Engine::spawn(script.shared(), tools, policy, config);
    engine
        .ops
        .send(Op::UserInput {
            text: "Приводи артикул к верхнему регистру.".to_owned(),
        })
        .unwrap();
    loop {
        let event = tokio::time::timeout(WAIT, engine.events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::TurnCompleted { .. } => break,
            Event::Error { message, .. } => panic!("{message}"),
            Event::ApprovalRequested { .. } => panic!("no question expected in {mode}"),
            _ => {}
        }
    }
    engine.ops.send(Op::Shutdown).unwrap();
    tokio::time::timeout(WAIT, &mut engine.task)
        .await
        .unwrap()
        .unwrap();
    script.verify();

    let sent = script.sent();
    assert_eq!(sent.len(), 5, "{sent:?}");

    // The first message: the preamble with the 1C section, then the user's text.
    let OutgoingContent::Text(first) = &sent[0].1.content else {
        panic!("first message is not text: {:?}", sent[0].1);
    };
    assert!(first.starts_with("<naparnik_env>"), "{first}");
    assert!(
        first.contains("1C:Enterprise project. Found:\n- Configuration"),
        "{first}"
    );
    assert!(first.contains("Configurator dump"), "{first}");
    assert!(
        first.contains("- Keep the file encoding and BOM."),
        "{first}"
    );
    assert!(first.contains("metadata_object"), "{first}");
    assert!(
        first.ends_with("\n\nПриводи артикул к верхнему регистру."),
        "{first}"
    );

    // metadata_object names the object module the model then opens.
    let object = result(&sent, 1);
    assert_eq!(object.tool_call_id, "c1");
    assert_eq!(object.status, ToolStatus::Ok, "{object:?}");
    let object = object.content.unwrap();
    assert!(object.starts_with("Справочник.Номенклатура"), "{object}");
    assert!(
        object.contains(&format!("  object module: {MODULE}\n")),
        "{object}"
    );

    // bsl_outline gives the procedure with its line range.
    let outline = result(&sent, 2);
    assert_eq!(outline.tool_call_id, "c2");
    assert_eq!(outline.status, ToolStatus::Ok, "{outline:?}");
    let outline = outline.content.unwrap();
    assert!(
        outline.contains("5-17 Процедура ПередЗаписью | region: ОбработчикиСобытий"),
        "{outline}"
    );

    // read_file shows the line to change (without the BOM and the CR).
    let read = result(&sent, 3);
    assert_eq!(read.tool_call_id, "c3");
    assert_eq!(read.status, ToolStatus::Ok, "{read:?}");
    let read = read.content.unwrap();
    assert!(read.contains(OLD_LINE), "{read}");
    assert!(
        !read.contains('\r') && !read.contains('\u{feff}'),
        "{read:?}"
    );

    let edit = result(&sent, 4);
    assert_eq!(edit.tool_call_id, "c4");
    assert_eq!(edit.status, ToolStatus::Ok, "{edit:?}");

    // The file: BOM kept, every line end CRLF, exactly the one line changed.
    let after = fs::read(&module).unwrap();
    assert!(after.starts_with(b"\xEF\xBB\xBF"), "BOM lost");
    let text = String::from_utf8(after[3..].to_vec()).unwrap();
    assert!(!text.starts_with('\u{feff}'), "BOM doubled");
    let lone_lf = text
        .char_indices()
        .filter(|&(i, c)| c == '\n' && (i == 0 || text.as_bytes()[i - 1] != b'\r'))
        .count();
    assert_eq!(lone_lf, 0, "lone LF in {text:?}");
    assert!(!text.replace("\r\n", "").contains('\r'), "lone CR");
    let expected = String::from_utf8(before[3..].to_vec()).unwrap().replacen(
        &format!("{OLD_LINE}\r\n"),
        &format!("{NEW_LINE}\r\n"),
        1,
    );
    assert_ne!(expected.as_bytes(), &before[3..]);
    assert_eq!(text, expected);
}
