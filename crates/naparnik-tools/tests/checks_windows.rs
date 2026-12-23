#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Checks after edits on Windows: a real program gets `{dir}` with spaces and Russian names as
//! one argument.
#![cfg(windows)]

use std::sync::Arc;

use naparnik_core::config::{Check, CheckOrigin};
use naparnik_core::tool::{ToolContext, ToolOutcome, ToolRegistry};
use naparnik_tools::Checks;
use serde_json::json;

#[tokio::test]
async fn dir_with_spaces_and_russian_names_reaches_the_program() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let command = ["cmd", "/d", "/c", "if", "exist", "{dir}", "echo", "found"];
    let check = Check {
        glob: "**/*.bsl".to_owned(),
        command: command.map(str::to_owned).to_vec(),
        timeout_sec: 30,
        max_output: 4000,
        origin: CheckOrigin::User,
    };
    let checks = Arc::new(Checks::new(&[check], false).unwrap());
    let mut tools = ToolRegistry::new();
    let outputs = Default::default();
    naparnik_tools::register_all_with_checks(&mut tools, Some(checks), &outputs).unwrap();
    let args = json!({"path": "Мои модули/Общий модуль/Module.bsl", "content": "x"});
    let ctx = ToolContext::new(root.clone(), root);
    let out = tools.get("write_file").unwrap().run(args, &ctx).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
    assert!(out.text.contains("exit code: 0\nfound"), "{}", out.text);
}
