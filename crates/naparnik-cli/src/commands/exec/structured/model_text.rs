//! What `exec --output-schema` tells the model.

use std::fmt::Write as _;

use super::schema::{Mismatch, Reason};

const INSTRUCTION: &str = "Finish your work with a final answer that is exactly one JSON value matching the JSON Schema below, and nothing else: no text before or after it.";
const REPAIR: &str = "Your final answer does not match the JSON Schema of the task:";
const REPAIR_END: &str = "Answer with exactly one JSON value that matches the schema, and nothing else. Do not call tools.";

/// The task with the instruction and the schema after it.
pub(super) fn task(task: &str, schema: &str) -> String {
    let request = format!("{INSTRUCTION}\n{}", schema.trim());
    naparnik_core::schema_task(task, &request)
}

/// The request to repair the answer.
pub(super) fn repair(errors: &[Mismatch]) -> String {
    let mut list = String::new();
    for e in errors {
        // Writing to a `String` cannot fail.
        let _ = write!(list, "\n- {}: {}", e.path, reason(&e.reason));
    }
    naparnik_core::repair_request(&format!("{REPAIR}{list}\n\n{REPAIR_END}"))
}

fn reason(reason: &Reason) -> String {
    match reason {
        Reason::NotJson => "the answer is not one JSON value".to_owned(),
        Reason::RepeatedKey(name) => format!("key \"{name}\" occurs twice in one object"),
        Reason::Type { wanted, found } => format!("expected {wanted}, got {found}"),
        Reason::Missing(name) => format!("required property \"{name}\" is missing"),
        Reason::Extra => "property is not allowed".to_owned(),
        Reason::NotListed => "value is not one of the enum values".to_owned(),
        Reason::NotConst => "value differs from const".to_owned(),
        Reason::MinItems(n) => format!("fewer than {n} items"),
        Reason::MaxItems(n) => format!("more than {n} items"),
        Reason::MinLength(n) => format!("shorter than {n} characters"),
        Reason::MaxLength(n) => format!("longer than {n} characters"),
        Reason::Minimum(n) => format!("less than {n}"),
        Reason::Maximum(n) => format!("greater than {n}"),
        Reason::NoVariant => "matches none of the anyOf variants".to_owned(),
    }
}
