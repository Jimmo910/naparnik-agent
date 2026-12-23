//! The texts of the property lines of `metadata_object` that go to the model. The values are the
//! identifiers of the dumps; names of objects and types are in 1C terms.

pub(super) const POSTING: &str = "Posting";
pub(super) const REGISTER_RECORDS: &str = "Register records";
pub(super) const SOURCE: &str = "Source";
pub(super) const EVENT: &str = "Event";
pub(super) const HANDLER: &str = "Handler";
pub(super) const METHOD: &str = "Method";
pub(super) const USE: &str = "Use";
pub(super) const REUSE: &str = "Return values reuse";
pub(super) const PERIODICITY: &str = "Periodicity";
pub(super) const WRITE_MODE: &str = "Write mode";
pub(super) const REGISTER_TYPE: &str = "Register type";

/// Where a common module runs; said even when nowhere.
pub(super) fn contexts(names: &[&str]) -> String {
    if names.is_empty() {
        "Contexts: none".to_owned()
    } else {
        format!("Contexts: {}", names.join(", "))
    }
}

pub(super) fn flags(names: &[&str]) -> Option<String> {
    (!names.is_empty()).then(|| format!("Flags: {}", names.join(", ")))
}

/// `shown` are the first names of `total`.
pub(super) fn list(title: &str, total: usize, shown: &[String]) -> String {
    let mut line = format!("{title} ({total}): {}", shown.join(", "));
    if total > shown.len() {
        line.push_str(&format!(", and {} more", total - shown.len()));
    }
    line
}
