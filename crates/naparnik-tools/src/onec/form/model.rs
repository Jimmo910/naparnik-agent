//! What a form is read into, the same for both dump formats.

use crate::onec::metadata::TypeDesc;

/// Deepest XML element read (a form element takes one or two levels).
pub(super) const MAX_DEPTH: usize = 200;
/// Most entries (elements, attributes, columns, commands, handlers) read from a form.
pub(super) const MAX_ENTRIES: usize = 20_000;

/// A title; the Russian text wins over the others.
#[derive(Debug, Clone, Default)]
pub(super) struct Title {
    pub text: Option<String>,
    lang: String,
    russian: bool,
}

impl Title {
    /// Configurator `Title/item/lang|content`, EDT `title/key|value`.
    pub(super) fn property(&mut self, rel: &[&str], value: &str) {
        match rel {
            ["title", "item", "lang"] | ["title", "key"] => value.clone_into(&mut self.lang),
            ["title", "item", "content"] | ["title", "value"] => {
                let russian = self.lang == "ru";
                if self.text.is_none() || (russian && !self.russian) {
                    self.text = Some(value.to_owned());
                    self.russian = russian;
                }
            }
            _ => {}
        }
    }
}

/// An event handler, or the action of a command (then `event` is empty).
#[derive(Debug, Clone, Default)]
pub(super) struct Handler {
    pub event: String,
    pub procedure: String,
    /// `Before`, `After` or `Override` in a form of an extension.
    pub call_type: Option<String>,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Element {
    /// The kind as the dump names it (`InputField`, `UsualGroup`, …).
    pub kind: String,
    pub name: String,
    pub data_path: String,
    /// The command of a button.
    pub command: String,
    pub title: Title,
    pub events: Vec<Handler>,
    pub depth: usize,
    /// A context menu, a tooltip and the like of another element.
    pub service: bool,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Column {
    pub name: String,
    /// The table of the main object the column is added to (empty for an own column).
    pub table: String,
    pub types: TypeDesc,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Attribute {
    pub name: String,
    pub types: TypeDesc,
    pub main: bool,
    /// The main table of a dynamic list, as the dump names it (empty for other attributes).
    pub main_table: String,
    /// A dynamic list reads with a query of its own, not from the main table alone.
    pub custom_query: bool,
    pub columns: Vec<Column>,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Command {
    pub name: String,
    pub actions: Vec<Handler>,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Parameter {
    pub name: String,
    pub types: TypeDesc,
    /// A key parameter: another value of it opens another form.
    pub key: bool,
    pub line: usize,
}

/// Why the form may be shown in part only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Problem {
    Broken(String),
    CutOff,
    TooDeep,
    TooMany,
}

#[derive(Debug, Default)]
pub(super) struct Form {
    pub title: Title,
    pub events: Vec<Handler>,
    pub attributes: Vec<Attribute>,
    pub commands: Vec<Command>,
    pub parameters: Vec<Parameter>,
    pub elements: Vec<Element>,
    pub problem: Option<Problem>,
}

/// Why nothing of a file can be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NotRead {
    /// The document element is not `Form`.
    NotAForm,
    /// Broken before the document element.
    Broken(String),
}
