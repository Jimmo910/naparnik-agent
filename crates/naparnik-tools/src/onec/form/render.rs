//! The form as text for the model, cut by whole entries like the outline of a module.

use super::super::label;
use super::model::{Attribute, Command, Element, Form, Handler, MAX_DEPTH, Parameter};
use super::model_text as mt;
use super::text::element_kind;

/// Characters kept free for the note when the result is cut.
const NOTE_RESERVE: usize = 400;
/// Deeper elements are indented like this one.
const MAX_INDENT: usize = 30;
/// Most handlers one row names; with names cut by `label`, a row stays within the result limit.
const MAX_ROW_HANDLERS: usize = 30;

/// The part of the form the model asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Only {
    Elements,
    Attributes,
    Commands,
    Parameters,
    Events,
}

impl Only {
    pub(super) fn parse(value: &str) -> Option<Self> {
        match value {
            "elements" => Some(Self::Elements),
            "attributes" => Some(Self::Attributes),
            "commands" => Some(Self::Commands),
            "parameters" => Some(Self::Parameters),
            "events" => Some(Self::Events),
            _ => None,
        }
    }

    /// The value of `only` that asks for this part.
    fn name(self) -> &'static str {
        match self {
            Self::Elements => "elements",
            Self::Attributes => "attributes",
            Self::Commands => "commands",
            Self::Parameters => "parameters",
            Self::Events => "events",
        }
    }
}

struct Row {
    text: String,
    /// The line of the entry in the form file; `None` for the title and the section headers.
    line: Option<usize>,
    /// The part the row belongs to; `None` for the title and the note of an empty result.
    part: Option<Only>,
}

#[derive(Default)]
struct Rows {
    all: Vec<Row>,
    /// The part the next rows belong to.
    part: Option<Only>,
}

impl Rows {
    fn header(&mut self, text: String) {
        self.push(text, None);
    }

    fn entry(&mut self, text: String, line: usize) {
        self.push(text, Some(line));
    }

    fn push(&mut self, text: String, line: Option<usize>) {
        let part = self.part;
        self.all.push(Row { text, line, part });
    }

    fn entries(&self) -> usize {
        self.all.iter().filter(|row| row.line.is_some()).count()
    }
}

/// `path` is the form file as the model sees it, `lines` its length.
pub(super) fn render(
    form: &Form,
    path: &str,
    lines: usize,
    only: Option<Only>,
    budget: usize,
) -> String {
    let mut head = mt::header(path, lines);
    if let Some(problem) = &form.problem {
        head.push('\n');
        head.push_str(&label(&mt::problem(problem)));
    }
    cut(head, &rows(form, only), only, path, budget)
}

fn rows(form: &Form, only: Option<Only>) -> Rows {
    let wanted = |part: Only| only.is_none_or(|o| o == part);
    let mut rows = Rows::default();
    if only.is_none()
        && let Some(title) = &form.title.text
    {
        rows.header(format!("{}{}", mt::TITLE, label(title)));
    }
    if wanted(Only::Events) {
        rows.part = Some(Only::Events);
        form_events(&mut rows, &form.events);
    }
    if wanted(Only::Attributes) {
        rows.part = Some(Only::Attributes);
        attributes(&mut rows, &form.attributes);
    }
    if wanted(Only::Commands) {
        rows.part = Some(Only::Commands);
        commands(&mut rows, &form.commands);
    }
    if wanted(Only::Parameters) {
        rows.part = Some(Only::Parameters);
        parameters(&mut rows, &form.parameters);
    }
    if wanted(Only::Elements) {
        rows.part = Some(Only::Elements);
        elements(&mut rows, &form.elements);
    }
    // The whole form has the handlers of elements in the tree.
    if only == Some(Only::Events) {
        rows.part = Some(Only::Events);
        element_events(&mut rows, &form.elements);
    }
    rows.part = None;
    if rows.entries() == 0 {
        rows.header(mt::EMPTY.to_owned());
    }
    rows
}

/// `-> Proc`, `(Before) -> Proc`.
fn action(handler: &Handler) -> String {
    let procedure = label(&handler.procedure);
    match &handler.call_type {
        Some(call_type) => format!("({}) -> {procedure}", label(call_type)),
        None => format!("-> {procedure}"),
    }
}

fn event(handler: &Handler) -> String {
    format!("{} {}", label(&handler.event), action(handler))
}

fn form_events(rows: &mut Rows, events: &[Handler]) {
    if events.is_empty() {
        return;
    }
    rows.header(mt::section(mt::FORM_EVENTS, events.len()));
    for handler in events {
        rows.entry(format!("  {}", event(handler)), handler.line);
    }
}

fn attributes(rows: &mut Rows, attributes: &[Attribute]) {
    if attributes.is_empty() {
        return;
    }
    rows.header(mt::section(mt::ATTRIBUTES, attributes.len()));
    for attribute in attributes {
        let mut text = typed("  ", &attribute.name, &attribute.types.describe());
        text.push_str(&list_source(attribute));
        if attribute.main {
            text.push(' ');
            text.push_str(mt::MAIN);
        }
        rows.entry(text, attribute.line);
        for column in &attribute.columns {
            let name = if column.table.is_empty() {
                column.name.clone()
            } else {
                format!("{}.{}", column.table, column.name)
            };
            rows.entry(typed("    ", &name, &column.types.describe()), column.line);
        }
    }
}

/// ` (Catalog.X, custom query)` of a dynamic list, empty for another attribute.
fn list_source(attribute: &Attribute) -> String {
    let mut source = Vec::new();
    if !attribute.main_table.is_empty() {
        source.push(label(&attribute.main_table));
    }
    if attribute.custom_query {
        source.push(mt::CUSTOM_QUERY.to_owned());
    }
    if source.is_empty() {
        String::new()
    } else {
        format!(" ({})", source.join(", "))
    }
}

/// `Name: Type`, or the name alone.
fn typed(indent: &str, name: &str, types: &str) -> String {
    let mut text = format!("{indent}{}", label(name));
    if !types.is_empty() {
        text.push_str(": ");
        text.push_str(&label(types));
    }
    text
}

fn commands(rows: &mut Rows, commands: &[Command]) {
    if commands.is_empty() {
        return;
    }
    rows.header(mt::section(mt::COMMANDS, commands.len()));
    for command in commands {
        let mut text = format!("  {}", label(&command.name));
        if !command.actions.is_empty() {
            text.push(' ');
            text.push_str(&listed(&command.actions, action, ", "));
        }
        rows.entry(text, command.line);
    }
}

fn parameters(rows: &mut Rows, parameters: &[Parameter]) {
    if parameters.is_empty() {
        return;
    }
    rows.header(mt::section(mt::PARAMETERS, parameters.len()));
    for parameter in parameters {
        let mut text = typed("  ", &parameter.name, &parameter.types.describe());
        if parameter.key {
            text.push(' ');
            text.push_str(mt::KEY);
        }
        rows.entry(text, parameter.line);
    }
}

/// The handlers of one row, at most [`MAX_ROW_HANDLERS`] of them and the number of the rest.
fn listed(handlers: &[Handler], show: fn(&Handler) -> String, separator: &str) -> String {
    let shown: Vec<String> = handlers.iter().take(MAX_ROW_HANDLERS).map(show).collect();
    let mut text = shown.join(separator);
    let rest = handlers.len() - shown.len();
    if rest > 0 {
        text.push_str(separator);
        text.push_str(&mt::more(rest));
    }
    text
}

/// Which elements to show: all but the service ones that have neither handlers nor anything to
/// show inside. The list is in document order, so one backward pass is enough.
fn shown(elements: &[Element]) -> Vec<bool> {
    let mut shown = vec![false; elements.len()];
    // Whether a shown element was met at this depth since the last element above it.
    let mut below = [false; MAX_DEPTH + 2];
    for (element, show) in elements.iter().zip(&mut shown).rev() {
        let depth = element.depth.min(MAX_DEPTH);
        let inside = std::mem::take(&mut below[depth + 1]);
        *show = !element.service || !element.events.is_empty() || inside;
        below[depth] |= *show;
    }
    shown
}

fn elements(rows: &mut Rows, elements: &[Element]) {
    let shown = shown(elements);
    let count = shown.iter().filter(|s| **s).count();
    if count == 0 {
        return;
    }
    rows.header(mt::section(mt::ELEMENTS, count));
    for (element, _) in elements.iter().zip(shown).filter(|(_, show)| *show) {
        rows.entry(element_line(element), element.line);
    }
}

/// `Kind Name = DataPath "Title" command X | OnChange -> Proc`.
fn element_line(element: &Element) -> String {
    let mut line = "  ".repeat(element.depth.min(MAX_INDENT) + 1);
    line.push_str(&label(element_kind(&element.kind)));
    line.push(' ');
    line.push_str(&label(&element.name));
    if !element.data_path.is_empty() {
        line.push_str(" = ");
        line.push_str(&label(&element.data_path));
    }
    if let Some(title) = element.title.text.as_deref().filter(|t| *t != element.name) {
        line.push_str(&format!(" \"{}\"", label(title)));
    }
    if !element.command.is_empty() {
        line.push(' ');
        line.push_str(mt::COMMAND);
        line.push_str(&label(&element.command));
    }
    if !element.events.is_empty() {
        line.push_str(" | ");
        line.push_str(&listed(&element.events, event, "; "));
    }
    line
}

fn element_events(rows: &mut Rows, elements: &[Element]) {
    let count: usize = elements.iter().map(|e| e.events.len()).sum();
    if count == 0 {
        return;
    }
    rows.header(mt::section(mt::ELEMENT_EVENTS, count));
    for element in elements {
        for handler in &element.events {
            let text = format!("  {}.{}", label(&element.name), event(handler));
            rows.entry(text, handler.line);
        }
    }
}

/// Joins the rows within `budget` characters; a cut result says where to read on.
fn cut(head: String, rows: &Rows, only: Option<Only>, path: &str, budget: usize) -> String {
    let total = rows.entries();
    let budget = budget.saturating_sub(NOTE_RESERVE);
    let mut used = head.chars().count();
    let mut out = head;
    let mut shown = 0usize;
    for (index, row) in rows.all.iter().enumerate() {
        let chars = row.text.chars().count() + 1;
        if shown > 0
            && used + chars > budget
            && let Some(note) = cut_note(&rows.all[index..], only, (shown, total), path)
        {
            out.push('\n');
            out.push_str(&note);
            return out;
        }
        used += chars;
        out.push('\n');
        out.push_str(&row.text);
        if row.line.is_some() {
            shown += 1;
        }
    }
    out
}

/// The note about the rows left out, `None` when no entry is among them. In the file the elements
/// come before attributes, commands and parameters: a whole form cut before its elements is read
/// on part by part, not from a line.
fn cut_note(
    rest: &[Row],
    only: Option<Only>,
    (shown, total): (usize, usize),
    path: &str,
) -> Option<String> {
    let mut entries = rest.iter().filter(|row| row.line.is_some()).peekable();
    let next = *entries.peek()?;
    if only.is_none() && next.part != Some(Only::Elements) {
        let mut parts: Vec<&str> = entries.filter_map(|row| row.part.map(Only::name)).collect();
        parts.dedup();
        return Some(mt::cut_parts(shown, total, &parts));
    }
    next.line.map(|line| mt::cut(shown, total, line, path))
}
