#![allow(clippy::unwrap_used)]
//! The size of every tool definition as it goes to the model (the `tools` field of a message,
//! measured by `context_report::tool_sizes`), and the guard that keeps the texts short.
//!
//! `cargo test -p naparnik-tools --test tool_sizes -- --nocapture` prints the table: characters
//! and estimated tokens per tool, the totals, and the schema of each tool without its
//! descriptions (to compare two versions of the texts: the schema itself must not change).

use std::sync::Arc;

use naparnik_api::ClientTool;
use naparnik_core::context_report::{ToolSize, tool_sizes};
use naparnik_core::loops::LoopPace;
use naparnik_core::tool::{Tool, ToolRegistry};
use naparnik_core::workmate::{Catalog, SkillTool};
use naparnik_tools::{GoalCheck, LoopNext, LoopStop};
use serde_json::Value;

/// Every built-in tool definition: the eight offered always, `command_output`, then the four 1C
/// tools, the two `/loop` tools, `skill` and the tool of `/goal`.
fn definitions() -> Vec<ClientTool> {
    let mut registry = ToolRegistry::new();
    naparnik_tools::register_all(&mut registry).unwrap();
    naparnik_tools::register_onec_tools(&mut registry, Vec::new()).unwrap();
    let mut tools = registry.client_tools();
    let pace = LoopPace::new();
    tools.push(LoopNext::new(pace.clone()).spec().into());
    tools.push(LoopStop::new(pace.clone()).spec().into());
    tools.push(SkillTool::new(Arc::new(Catalog::default())).spec().into());
    tools.push(GoalCheck::new(pace).spec().into());
    tools
}

/// `value` without the `description` keys of the parameters: what the schema itself says.
fn skeleton(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, v)| !(key.as_str() == "description" && v.is_string()))
                .map(|(key, v)| (key.clone(), skeleton(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(skeleton).collect()),
        other => other.clone(),
    }
}

fn total(sizes: &[ToolSize]) -> (usize, u64) {
    sizes
        .iter()
        .fold((0, 0), |(c, t), s| (c + s.size.chars, t + s.size.tokens))
}

#[test]
fn print_the_sizes_of_the_tool_definitions() {
    let tools = definitions();
    let sizes = tool_sizes(&tools);
    println!("tool\tchars\ttokens\tdescription chars");
    for (tool, size) in tools.iter().zip(&sizes) {
        println!(
            "{}\t{}\t{}\t{}",
            size.name,
            size.size.chars,
            size.size.tokens,
            tool.description.chars().count()
        );
    }
    let groups = [
        ("always offered (8)", 8),
        ("+ command_output: exec (9)", 9),
        ("+ 1C (13)", 13),
        ("+ 1C + loop (15)", 15),
        ("+ skill (16)", 16),
        ("all (17)", 17),
    ];
    for (label, n) in groups {
        let (chars, tokens) = total(&sizes[..n]);
        println!("{label}\t{chars}\t{tokens}");
    }
    for tool in &tools {
        println!("schema {}: {}", tool.name, skeleton(&tool.parameters));
    }
    assert_eq!(tools.len(), 17);
}

/// The eight tools offered with every message, as JSON: 2619 characters on 18.12.2026 (4883
/// before the texts were shortened), plus about 10 %. Raised on 23.12.2026 for `output_mode` and
/// `offset` of `grep`, which let a search in a big dump be read in parts (about 2960 characters).
const ALWAYS_OFFERED_BUDGET: usize = 3020;

/// The cap on the top-level description of a tool every model already knows.
const WELL_KNOWN_DESC_MAX: usize = 120;

const WELL_KNOWN: [&str; 7] = [
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "edit_file",
    "write_file",
    "run_command",
];

/// The texts do not grow back unnoticed: a longer text needs a reason and a new budget here.
#[test]
fn the_definitions_stay_short() {
    let tools = definitions();
    let names: Vec<&str> = tools[..8].iter().map(|t| t.name.as_str()).collect();
    let mut expected = WELL_KNOWN.to_vec();
    expected.push("update_plan");
    assert_eq!(names, expected, "the eight tools offered always");
    let (chars, _) = total(&tool_sizes(&tools[..8]));
    assert!(
        chars <= ALWAYS_OFFERED_BUDGET,
        "the eight tools take {chars} characters, the budget is {ALWAYS_OFFERED_BUDGET}"
    );
    for tool in tools
        .iter()
        .filter(|t| WELL_KNOWN.contains(&t.name.as_str()))
    {
        let len = tool.description.chars().count();
        assert!(
            len < WELL_KNOWN_DESC_MAX,
            "{}: the description has {len} characters",
            tool.name
        );
    }
}

/// What `exec` and an agent that runs commands pay for reading a cut output: the definition of
/// `command_output`. Raised on 23.12.2026 from 265 for `offset` and `search`, which reach the
/// middle of an output with one call instead of five.
const COMMAND_OUTPUT_BUDGET: usize = 440;

#[test]
fn reading_a_cut_output_stays_cheap() {
    let tools = definitions();
    assert_eq!(tools[8].name, "command_output");
    let (chars, _) = total(&tool_sizes(&tools[8..9]));
    assert!(chars <= COMMAND_OUTPUT_BUDGET, "{chars} characters");
}

/// What an interactive session pays for background commands with every message: one parameter of
/// `run_command` and two tools. Raised on 23.12.2026 from 620 with [`COMMAND_OUTPUT_BUDGET`].
const BACKGROUND_BUDGET: usize = 800;

#[test]
fn background_commands_stay_cheap() {
    let mut registry = ToolRegistry::new();
    let background = Default::default();
    naparnik_tools::register_session_tools(&mut registry, None, &background).unwrap();
    let (chars, tokens) = total(&tool_sizes(&registry.client_tools()));
    let (plain, plain_tokens) = total(&tool_sizes(&definitions()[..8]));
    let added = chars - plain;
    println!(
        "background: {added} characters, {} tokens",
        tokens - plain_tokens
    );
    assert!(added <= BACKGROUND_BUDGET, "{added} characters");
}

/// A parameter without a description has no `description` key at all, never an empty one.
#[test]
fn no_empty_descriptions() {
    fn check(tool: &str, value: &Value) {
        match value {
            Value::Object(map) => {
                if let Some(desc) = map.get("description") {
                    assert!(
                        desc.as_str().is_some_and(|d| !d.trim().is_empty()),
                        "{tool}: empty description"
                    );
                }
                map.values().for_each(|v| check(tool, v));
            }
            Value::Array(items) => items.iter().for_each(|v| check(tool, v)),
            _ => {}
        }
    }
    for tool in definitions() {
        assert!(!tool.description.trim().is_empty(), "{}", tool.name);
        check(&tool.name, &tool.parameters);
    }
}
