//! The texts of `form_outline` that go to the model.

use super::model::{MAX_DEPTH, MAX_ENTRIES, Problem};

pub(super) const DESCRIPTION: &str = "Structure of a 1C managed form (Ext/Form.xml or \
     Form.form): title, attributes with types, commands with their procedures, parameters, the \
     tree of elements with data paths, event handlers with procedure names. Cheaper than reading \
     the form file.";
pub(super) const PATH: &str = "The form file, the directory of the form or its module";

pub(super) const TITLE: &str = "Title: ";
pub(super) const FORM_EVENTS: &str = "Form events";
pub(super) const ATTRIBUTES: &str = "Attributes";
pub(super) const COMMANDS: &str = "Commands";
pub(super) const PARAMETERS: &str = "Parameters";
pub(super) const ELEMENTS: &str = "Elements";
pub(super) const ELEMENT_EVENTS: &str = "Element events";
pub(super) const MAIN: &str = "[main]";
pub(super) const COMMAND: &str = "command ";
pub(super) const KEY: &str = "[key]";
pub(super) const CUSTOM_QUERY: &str = "custom query";
pub(super) const EMPTY: &str = "(nothing to show)";

pub(super) fn header(path: &str, lines: usize) -> String {
    format!("{path}: {lines} lines")
}

pub(super) fn section(name: &str, count: usize) -> String {
    format!("{name} ({count}):")
}

pub(super) fn cut(shown: usize, total: usize, next_line: usize, path: &str) -> String {
    format!(
        "… {shown} of {total} entries shown; the form outline was cut at the result size limit. \
         The next entry is at line {next_line} of {path}: read on with read_file \
         (offset={next_line}), find a name with grep, or ask for one part with only"
    )
}

/// The note of a form cut before its elements: `parts` are the values of `only` for the rest.
pub(super) fn cut_parts(shown: usize, total: usize, parts: &[&str]) -> String {
    let asks: Vec<String> = parts
        .iter()
        .map(|part| format!("only=\"{part}\""))
        .collect();
    format!(
        "… {shown} of {total} entries shown; the form outline was cut at the result size limit. \
         Not shown in full, ask for each: {}",
        asks.join(", ")
    )
}

/// The handlers of a row past the limit.
pub(super) fn more(count: usize) -> String {
    format!("and {count} more")
}

pub(super) fn problem(problem: &Problem) -> String {
    match problem {
        Problem::Broken(message) => {
            format!("Note: XML parse error, only what comes before it is shown: {message}")
        }
        Problem::CutOff => {
            "Note: the file is cut off (not all elements are closed); it is shown in part"
                .to_owned()
        }
        Problem::TooDeep => {
            format!("Note: XML nested deeper than {MAX_DEPTH} levels; reading stopped there")
        }
        Problem::TooMany => {
            format!("Note: more than {MAX_ENTRIES} entries; reading stopped there")
        }
    }
}

pub(super) fn not_a_form(path: &str) -> String {
    format!(
        "{path}: not a managed form. Give the form file (Ext/Form.xml of a Configurator dump, \
         Form.form of EDT), the directory of the form or its Module.bsl"
    )
}

pub(super) fn unknown_only(value: &str) -> String {
    format!("only must be elements, attributes, commands, parameters or events (got: {value})")
}
