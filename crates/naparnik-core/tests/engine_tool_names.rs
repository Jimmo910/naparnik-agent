//! The API takes tool names of at most 64 characters: a longer one goes to the model shortened, and
//! a call by the short name is a call of the tool with its real name everywhere else.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::{FakeTool, Harness, Log, ROOT, budget, config, policy_with};
use naparnik_api::{OutgoingContent, OutgoingMessage, ToolStatus};
use naparnik_core::config::{PermissionMode, PermissionRules};
use naparnik_core::context_report::ContextSources;
use naparnik_core::permissions::Confirmations;
use naparnik_core::preamble::{PreambleFacts, build_preamble};
use naparnik_core::protocol::{ApprovalKind, Decision, Event, Op, Risk, ToolKind};
use naparnik_core::queue::Queued;
use naparnik_core::tool::{SharedTools, Tool, ToolContext, ToolOutput, ToolRegistry, ToolSpec};
use naparnik_testkit::{ScriptedBackend, SseBuilder};
use serde_json::Value;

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

async fn question(h: &mut Harness) -> Vec<Event> {
    h.until(|e| matches!(e, Event::ApprovalRequested { .. }))
        .await
}

fn two_rounds(first: &[(&str, &str, &str)], calls: &[(&str, &str, &str)]) -> ScriptedBackend {
    let script = ScriptedBackend::new();
    script
        .expect_create("conv-1")
        .expect_send(
            SseBuilder::new()
                .user_echo("u1", None)
                .assistant_start("a1", "u1")
                .assistant_final("a1", "u1", "", first, "tool_calls", None),
        )
        .expect_send(SseBuilder::new().assistant_final("a2", "a1", "", calls, "tool_calls", None))
        .expect_send(SseBuilder::new().assistant_final("a3", "a2", "Done", &[], "stop", None))
        .always_budget(Ok(budget()));
    script
}

fn two_messages() -> ScriptedBackend {
    let first = [("start", FITS, r#"{"must_ask":"start"}"#)];
    let calls = [
        ("d", DAY_SHORT, "{}"),
        ("m", MONTH_SHORT, "{}"),
        ("f", FITS, "{}"),
    ];
    let script = two_rounds(&first, &calls);
    let next = [("new", DAY_SHORT, "{}")];
    script
        .expect_send(
            SseBuilder::new()
                .user_echo("u2", Some("a3"))
                .assistant_start("a4", "u2")
                .assistant_final("a4", "u2", "", &next, "tool_calls", None),
        )
        .expect_send(SseBuilder::new().assistant_final("a5", "a4", "Done", &[], "stop", None));
    script
}

/// A server publishes a new list between two rounds. The names sent with the user message
/// still identify the client calls and their rules. A replacement is used right away.
#[tokio::test]
async fn the_tools_of_a_message_keep_their_names_and_rules() {
    let shared = SharedTools::default();
    let old = Log::default();
    let tool = |name| Arc::new(FakeTool::new(name, Risk::Network, &old));
    shared.replace("demo", vec![tool(DAY), tool(MONTH), tool(FITS)]);
    let mut registry = ToolRegistry::new();
    registry.share(shared.clone());
    let rules = PermissionRules {
        ask: vec![DAY.to_owned()],
        deny: vec![MONTH.to_owned()],
        ..PermissionRules::default()
    };
    let policy = policy_with(PermissionMode::FullAuto, rules);
    let mut h = Harness::start(two_messages(), registry, policy, config()).await;
    h.input("go");
    let first = question(&mut h).await;
    assert_eq!(offered(&h.sent()[0]), [DAY_SHORT, MONTH_SHORT, FITS]);
    shared.replace("demo", vec![]);
    let new = Log::default();
    shared.replace(
        "demo",
        vec![
            tool(MONTH),
            Arc::new(FakeTool::new(FITS, Risk::Network, &new)),
        ],
    );
    h.send(Op::Approval {
        request_id: Harness::request_id(&first),
        decision: Decision::Allow,
    });
    let events = h.turn().await;
    assert_eq!(called(&events), [DAY, MONTH, FITS]);
    assert!(events.iter().any(|e| matches!(e, Event::ToolCallStarted {
        name, kind: ToolKind::Client, ..
    } if name == DAY)));
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::ApprovalRequested { .. }))
    );
    let sent = h.sent();
    let OutgoingContent::ToolResults(results) = &sent[2].content else {
        unreachable!()
    };
    assert_eq!(results[0].status, ToolStatus::Error);
    assert!(
        results[0]
            .content
            .as_deref()
            .unwrap()
            .contains("no longer available")
    );
    assert_eq!(results[1].status, ToolStatus::Rejected);
    assert_eq!(results[2].status, ToolStatus::Ok);
    assert_eq!(old.lines().len(), 2);
    assert_eq!(new.lines().len(), 2);

    // The short name is now itself the real name of a new tool.
    shared.replace(
        "demo",
        vec![Arc::new(FakeTool::new(DAY_SHORT, Risk::Network, &new))],
    );
    h.input("next");
    let events = h.turn().await;
    assert_eq!(called(&events), [DAY_SHORT]);
    assert_eq!(new.lines().len(), 4);
    h.finish().await;
}

fn repeated_call(queued: bool) -> ScriptedBackend {
    let script = ScriptedBackend::new();
    let first = [("start", FITS, "{}")];
    script.expect_create("conv-1").expect_send(
        SseBuilder::new()
            .user_echo("u1", None)
            .assistant_start("a1", "u1")
            .assistant_final("a1", "u1", "", &first, "tool_calls", None),
    );
    let echo = SseBuilder::new().tool_message("t1", "a1", "start", FITS, "ok", None);
    let parent = if queued {
        script.expect_send(echo);
        "t1"
    } else {
        script.expect_send(echo.assistant_final("a2", "t1", "Done", &[], "stop", None));
        "a2"
    };
    let calls = [
        ("again", FITS, "{}"),
        ("resource", "read_mcp_resource", "{}"),
    ];
    script
        .expect_send(
            SseBuilder::new()
                .user_echo("u2", Some(parent))
                .assistant_start("a3", "u2")
                .assistant_final("a3", "u2", "", &calls, "tool_calls", None),
        )
        .expect_send(SseBuilder::new().assistant_final("a4", "a3", "Done", &[], "stop", None))
        .always_budget(Ok(budget()));
    script
}

#[tokio::test]
async fn repeated_mcp_calls_report_an_empty_list_to_the_model() {
    for queued in [false, true] {
        let shared = SharedTools::default();
        let log = Log::default();
        shared.replace(
            "warehouse-reports",
            vec![Arc::new(FakeTool::new(FITS, Risk::Network, &log))],
        );
        let mut registry = ToolRegistry::new();
        registry.share(shared.clone());
        let policy = if queued {
            common::policy(PermissionMode::Ask)
        } else {
            common::policy(PermissionMode::FullAuto).with_confirmations(Confirmations::SkipAll)
        };
        let mut h = Harness::start(repeated_call(queued), registry, policy, config()).await;
        h.input("go");
        if queued {
            let first = question(&mut h).await;
            h.engine.queue.push(Queued::Message("again".into()));
            shared.replace("warehouse-reports", vec![]);
            h.send(Op::Approval {
                request_id: Harness::request_id(&first),
                decision: Decision::Allow,
            });
        } else {
            h.turn().await;
            shared.replace("warehouse-reports", vec![]);
            h.input("again");
        }
        let events = h.turn().await;
        let sent = h.sent();
        assert!(offered(&sent[2]).is_empty());
        let OutgoingContent::ToolResults(results) = &sent[3].content else {
            unreachable!()
        };
        assert_eq!(results.len(), 2);
        for result in results {
            assert!(events.iter().any(|e| matches!(e, Event::ToolCallStarted {
                call_id, kind: ToolKind::Client, ..
            } if call_id == &result.tool_call_id)));
            assert_eq!(result.status, ToolStatus::Error);
            assert!(
                result
                    .content
                    .as_deref()
                    .unwrap()
                    .contains("no longer available")
            );
        }
        assert_eq!(log.lines().len(), 2);
        h.finish().await;
    }
}

struct SignedIn(AtomicBool);

#[async_trait::async_trait]
impl Tool for SignedIn {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: DAY.into(),
            description: "Report".into(),
            parameters: serde_json::json!({"type": "object"}),
        }
    }

    fn offered(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn risk(&self, _: &Value, _: &ToolContext) -> Risk {
        Risk::Network
    }

    fn summary(&self, _: &Value, _: &ToolContext) -> String {
        DAY.into()
    }

    async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
        assert!(!self.offered());
        ToolOutput::error("Sign in to use this tool")
    }
}

#[tokio::test]
async fn a_tool_waiting_for_sign_in_gives_its_own_answer() {
    let shared = SharedTools::default();
    let tool = Arc::new(SignedIn(AtomicBool::new(true)));
    shared.replace("warehouse-reports", vec![tool.clone()]);
    let mut registry = ToolRegistry::new();
    registry.share(shared);
    let script = two_rounds(
        &[("s", "mcp__knowledge-hub__Search_ITS", "{}")],
        &[("d", DAY_SHORT, "{}")],
    );
    let mut settings = config();
    settings.server_tools.auto_accept.clear();
    let mut h = Harness::start(
        script,
        registry,
        common::policy(PermissionMode::Ask),
        settings,
    )
    .await;
    h.input("go");
    let first = question(&mut h).await;
    assert!(matches!(
        first.last(),
        Some(Event::ApprovalRequested {
            kind: ApprovalKind::ServerTool,
            ..
        })
    ));
    tool.0.store(false, Ordering::Relaxed);
    h.send(Op::Approval {
        request_id: Harness::request_id(&first),
        decision: Decision::Deny { comment: None },
    });
    let asked = question(&mut h).await;
    assert_eq!(started(&asked), [DAY]);
    assert!(matches!(
        asked.last(),
        Some(Event::ApprovalRequested {
            kind: ApprovalKind::Tool,
            ..
        })
    ));
    h.send(Op::Approval {
        request_id: Harness::request_id(&asked),
        decision: Decision::Allow,
    });
    h.turn().await;
    let sent = h.sent();
    let OutgoingContent::ToolResults(results) = &sent[2].content else {
        unreachable!()
    };
    assert_eq!(results[0].status, ToolStatus::Error);
    assert_eq!(
        results[0].content.as_deref(),
        Some("Sign in to use this tool")
    );
    h.finish().await;
}
