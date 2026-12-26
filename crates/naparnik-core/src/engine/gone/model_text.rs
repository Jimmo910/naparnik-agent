//! A result with no confirmation may describe an edit already made.

use naparnik_api::ToolCall;

use crate::session::UnconfirmedCall;

pub(super) fn detail(call: &ToolCall) -> Option<String> {
    let args = serde_json::from_str::<serde_json::Value>(&call.arguments).ok()?;
    let value = args.get("path").or_else(|| args.get("command"))?.as_str()?;
    Some(value.chars().take(120).collect())
}

fn describe(call: &UnconfirmedCall) -> String {
    let detail = call
        .detail
        .as_ref()
        .map(|value| format!(" {value:?}"))
        .unwrap_or_default();
    format!("{}{detail} ({})", call.name, call.id)
}

pub(in crate::engine) fn note(calls: &[UnconfirmedCall]) -> Option<String> {
    let mut ran = Vec::new();
    let mut uncertain = Vec::new();
    for call in calls {
        if call.uncertain {
            uncertain.push(describe(call));
        } else {
            ran.push(describe(call));
        }
    }
    let mut parts = Vec::new();
    if !ran.is_empty() {
        parts.push(format!(
            "These calls ran. Their results may not have reached you. Check their effects before retrying.\n{}",
            ran.join(", ")
        ));
    }
    if !uncertain.is_empty() {
        parts.push(format!(
            "It is unknown whether these calls ran. Check their effects before retrying.\n{}",
            uncertain.join(", ")
        ));
    }
    (!parts.is_empty()).then(|| parts.join("\n"))
}
