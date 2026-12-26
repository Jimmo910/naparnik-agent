//! A rejected batch may include edits already made.

pub(super) fn ran(ids: &str) -> String {
    format!(
        "These calls ran but the service refused their results: {ids}. Check their effects before retrying."
    )
}
