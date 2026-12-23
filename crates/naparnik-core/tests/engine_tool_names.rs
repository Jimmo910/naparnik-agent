//! The API takes tool names of at most 64 characters: a longer one goes to the model shortened, and
//! a call by the short name is a call of the tool with its real name everywhere else.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::sync::Arc;

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy_with};
use naparnik_api::{OutgoingContent, OutgoingMessage, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::context_report::ContextSources;
use naparnik_core::preamble::{PreambleFacts, build_preamble};
use naparnik_core::protocol::{Event, Risk};
use naparnik_core::tool::ToolRegistry;
use naparnik_testkit::{ScriptedBackend, SseBuilder};

/// Two names with the same first 73 characters, and what the model gets for them.
const DAY: &str = "mcp__warehouse-reports__get_turnover_of_goods_by_warehouse_and_period_by_day";
const DAY_SHORT: &str = "mcp__warehouse-reports__get_turnover_of_goods_by_wareho_99c78fe6";
const MONTH: &str =
    "mcp__warehouse-reports__get_turnover_of_goods_by_warehouse_and_period_by_month";
const MONTH_SHORT: &str = "mcp__warehouse-reports__get_turnover_of_goods_by_wareho_884c8435";
/// Exactly 64 characters.
const FITS: &str = "mcp__warehouse-reports__get_turnover_of_goods_by_warehouse_an_64";

fn tools(log: &Log) -> ToolRegistry {
    let mut tools = ToolRegistry::new();
    for name in [DAY, MONTH, FITS] {
        tools
            .register(Arc::new(FakeTool::new(name, Risk::Network, log)))
            .unwrap();
    }
    tools
}

fn offered(message: &OutgoingMessage) -> Vec<&str> {
    message.tools.iter().map(|t| t.name.as_str()).collect()
}

fn started(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallStarted { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

fn called(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::AssistantMessage { tool_calls, .. } => Some(tool_calls),
            _ => None,
        })
        .flatten()
        .map(|call| call.name.as_str())
        .collect()
}

/// The model reads the short names, `/context all` shows the user the real ones.
#[tokio::test]
async fn the_preamble_has_the_short_names_and_the_context_report_the_real_ones() {
    let tools = tools(&Log::default());
    let root = Path::new(ROOT);
    let facts = PreambleFacts::detect(root, root, PermissionMode::Ask, tools.names());
    let preamble = build_preamble(&facts, &[]);
    assert!(preamble.contains(&format!("{DAY_SHORT}, {MONTH_SHORT}, {FITS}")));
    let report = ContextSources::new(&facts, &[], tools)
        .report(None, true)
        .await;
    for name in [DAY, MONTH, FITS] {
        assert!(report.contains(name), "{report}");
    }
    assert!(!report.contains(DAY_SHORT), "{report}");
}

#[tokio::test]
async fn calls_by_short_names_reach_the_tools_with_the_real_ones() {
    let calls = [
        ("c1", DAY_SHORT, r#"{"path":"one"}"#),
        ("c2", MONTH_SHORT, r#"{"path":"two"}"#),
        ("c3", FITS, r#"{"path":"three"}"#),
    ];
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
                .assistant_start("a2", "a1")
                .assistant_final("a2", "a1", "Готово.", &[], "stop", None),
        )
        .always_budget(Ok(budget()));
    // The rule holds the real name.
    let rules = PermissionRules {
        deny: vec![MONTH.to_owned()],
        ..PermissionRules::default()
    };
    let log = Log::default();
    let policy = policy_with(PermissionMode::FullAuto, rules);
    let mut h = Harness::start(script, tools(&log), policy, config()).await;
    h.input("go");
    let events = h.turn().await;

    let sent = h.sent();
    assert_eq!(offered(&sent[0]), [DAY_SHORT, MONTH_SHORT, FITS]);
    assert_eq!(called(&events), [DAY, MONTH, FITS]);
    assert_eq!(started(&events), [DAY, MONTH, FITS]);
    let ran: Vec<String> = [(DAY, "one"), (FITS, "three")]
        .iter()
        .flat_map(|(name, arg)| [format!("start {name} {arg}"), format!("end {name} {arg}")])
        .collect();
    assert_eq!(log.lines(), ran);
    let OutgoingContent::ToolResults(results) = &sent[1].content else {
        unreachable!("the second message holds the results")
    };
    let results: Vec<(&str, ToolStatus)> = results
        .iter()
        .map(|r| (r.tool_call_id.as_str(), r.status))
        .collect();
    assert_eq!(
        results,
        [
            ("c1", ToolStatus::Ok),
            ("c2", ToolStatus::Rejected),
            ("c3", ToolStatus::Ok)
        ]
    );
    h.finish().await;
}
