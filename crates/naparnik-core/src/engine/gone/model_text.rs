//! A result with no confirmation may describe an edit already made.

use naparnik_api::ToolCall;

fn describe(call: &ToolCall) -> String {
    let args = serde_json::from_str::<serde_json::Value>(&call.arguments).ok();
    let detail = args
        .as_ref()
        .and_then(|args| args.get("path").or_else(|| args.get("command")))
        .and_then(|value| value.as_str())
        .map(|value| format!(" {:?}", value.chars().take(120).collect::<String>()))
        .unwrap_or_default();
    format!("{}{detail} ({})", call.name, call.id)
}

pub(super) fn ran(calls: &[&ToolCall]) -> String {
    let list = calls
        .iter()
        .map(|call| describe(call))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "These calls ran. Their results may not have reached you. Check their effects before retrying.\n{list}"
    )
}
