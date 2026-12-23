//! A managed form read from either dump format into one shape.
//!
//! Configurator: `Ext/Form.xml` with `Form/ChildItems/<Kind name="…">`, `Attributes/Attribute`,
//! `Commands/Command` and `Events/Event`. EDT: `Form.form` with `items xsi:type="…"`,
//! `attributes`, `formCommands` and `handlers`. Everything else (layout, colours, the `BaseForm`
//! copy inside an adopted form) is passed over. The walk is streaming and nothing here recurses:
//! the elements are a flat list in document order, each with its depth. What it is read into is
//! in `model.rs`.

use std::ops::ControlFlow;

use naparnik_core::onec::DumpFormat;
use naparnik_core::onec::xml::{XmlNode, scan_at};

use super::model::{
    Attribute, Column, Command, Element, Form, Handler, MAX_DEPTH, MAX_ENTRIES, NotRead, Parameter,
    Problem,
};
use crate::onec::metadata::TypeDesc;

/// The elements a control has of its own, in lowercase; shown only when they hold something.
const SERVICE: [&str; 6] = [
    "autocommandbar",
    "contextmenu",
    "extendedtooltip",
    "searchstringaddition",
    "viewstatusaddition",
    "searchcontroladdition",
];

#[derive(Debug, Clone, Copy)]
enum Owner {
    Form,
    Element(usize),
    Command,
}

/// What the XML element being read describes. Attributes, columns and commands are always the
/// last of their list.
#[derive(Debug, Clone, Copy)]
enum Frame {
    Form,
    Element(usize),
    Attribute,
    ExtraColumns,
    Column,
    Command,
    Parameter,
    Handler(Owner),
}

/// The start tag of a child being classified.
struct Tag<'a> {
    attributes: &'a [(String, String)],
    line: usize,
}

impl Tag<'_> {
    fn attribute(&self, name: &str) -> &str {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map_or("", |(_, value)| value.as_str())
    }
}

/// Reads a form. What was read before a fault is kept, with the fault in [`Form::problem`].
pub(super) fn parse(text: &str, format: DumpFormat) -> Result<Form, NotRead> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut parser = Parser {
        format,
        source: text.as_bytes(),
        counted: 0,
        line: 1,
        stack: Vec::new(),
        form: Form::default(),
        extra_table: String::new(),
        entries: 0,
        is_form: false,
        closed: false,
    };
    let result = scan_at(text, |node, at| parser.step(node, at));
    let broken = result.err().map(|error| error.to_string());
    if !parser.is_form {
        return Err(broken.map_or(NotRead::NotAForm, NotRead::Broken));
    }
    let mut form = parser.form;
    if let Some(message) = broken {
        form.problem = Some(Problem::Broken(message));
    } else if !parser.closed && form.problem.is_none() {
        form.problem = Some(Problem::CutOff);
    }
    Ok(form)
}

struct Parser<'a> {
    format: DumpFormat,
    source: &'a [u8],
    /// The byte offset up to which lines are counted, and the line there.
    counted: usize,
    line: usize,
    /// The frames with the level of their XML element.
    stack: Vec<(usize, Frame)>,
    form: Form,
    extra_table: String,
    entries: usize,
    is_form: bool,
    closed: bool,
}

impl Parser<'_> {
    fn step(&mut self, node: XmlNode<'_>, at: usize) -> ControlFlow<()> {
        let flow = match node {
            XmlNode::Start { path, attributes } => {
                let line = self.line_at(at);
                self.start(path, &Tag { attributes, line })
            }
            XmlNode::End { path, text } => self.end(path, text.trim()),
        };
        if self.entries > MAX_ENTRIES {
            self.form.problem = Some(Problem::TooMany);
            return ControlFlow::Break(());
        }
        flow
    }

    /// The line of the byte offset `at`; offsets only grow.
    fn line_at(&mut self, at: usize) -> usize {
        let at = at.min(self.source.len());
        if let Some(passed) = self.source.get(self.counted..at) {
            self.line += passed.iter().filter(|byte| **byte == b'\n').count();
            self.counted = at;
        }
        self.line
    }

    fn start(&mut self, path: &[String], tag: &Tag<'_>) -> ControlFlow<()> {
        if path.len() > MAX_DEPTH {
            self.form.problem = Some(Problem::TooDeep);
            return ControlFlow::Break(());
        }
        let level = path.len().saturating_sub(1);
        let Some(&(top, frame)) = self.stack.last() else {
            // The document element.
            if path.first().is_none_or(|root| root != "Form") {
                return ControlFlow::Break(());
            }
            self.is_form = true;
            self.stack.push((level, Frame::Form));
            return ControlFlow::Continue(());
        };
        let rel = path.get(top + 1..).unwrap_or_default();
        if rel.len() <= 3 {
            let rel: Vec<&str> = rel.iter().map(String::as_str).collect();
            let child = match self.format {
                DumpFormat::Configurator => self.configurator_child(frame, &rel, tag),
                DumpFormat::Edt => self.edt_child(frame, &rel, tag),
            };
            if let Some(child) = child {
                self.stack.push((level, child));
            }
        }
        ControlFlow::Continue(())
    }

    fn configurator_child(&mut self, frame: Frame, rel: &[&str], tag: &Tag<'_>) -> Option<Frame> {
        let name = tag.attribute("name");
        Some(match (frame, rel) {
            (Frame::Form | Frame::Element(_), ["ChildItems", kind]) => {
                self.element(frame, kind, name, tag.line)
            }
            (Frame::Form | Frame::Element(_), [kind]) if is_service(kind) => {
                self.service(frame, kind, name, tag.line)
            }
            // The table of a Gantt chart is not among its `ChildItems`.
            (Frame::Element(_), ["Table"]) => self.element(frame, "Table", name, tag.line),
            (Frame::Form, ["Parameters", "Parameter"]) => self.parameter(name, tag.line),
            (Frame::Form, ["Attributes", "Attribute"]) => self.attribute(name, tag.line),
            (Frame::Form, ["Commands", "Command"]) => self.command(name, tag.line),
            (Frame::Form, ["Events", "Event"]) => self.handler(Owner::Form, tag),
            (Frame::Element(at), ["Events", "Event"]) => self.handler(Owner::Element(at), tag),
            (Frame::Command, ["Action"]) => self.handler(Owner::Command, tag),
            (Frame::Attribute, ["Columns", "Column"]) => {
                self.extra_table.clear();
                self.column(name, tag.line)
            }
            (Frame::Attribute, ["Columns", "AdditionalColumns"]) => {
                tag.attribute("table").clone_into(&mut self.extra_table);
                Frame::ExtraColumns
            }
            (Frame::ExtraColumns, ["Column"]) => self.column(name, tag.line),
            _ => return None,
        })
    }

    fn edt_child(&mut self, frame: Frame, rel: &[&str], tag: &Tag<'_>) -> Option<Frame> {
        Some(match (frame, rel) {
            (Frame::Form | Frame::Element(_), ["items"]) => {
                // `xsi:type="form:FormField"`.
                let class = local(tag.attribute("type"));
                self.element(frame, class, "", tag.line)
            }
            (Frame::Form | Frame::Element(_), [kind]) if is_service(kind) => {
                self.service(frame, kind, "", tag.line)
            }
            (Frame::Element(_), ["extInfo", "autoTable"]) => {
                self.element(frame, "Table", "", tag.line)
            }
            (Frame::Element(at), ["extInfo"]) => {
                self.kind_of_ext_info(at, tag.attribute("type"));
                return None;
            }
            (Frame::Form, ["parameters"]) => self.parameter("", tag.line),
            (Frame::Form, ["attributes"]) => self.attribute("", tag.line),
            (Frame::Form, ["formCommands"]) => self.command("", tag.line),
            (Frame::Form, ["handlers"] | ["extInfo", "handlers"]) => self.handler(Owner::Form, tag),
            (Frame::Element(at), ["handlers"] | ["extInfo", "handlers"]) => {
                self.handler(Owner::Element(at), tag)
            }
            (Frame::Attribute, ["columns"]) => {
                self.extra_table.clear();
                self.column("", tag.line)
            }
            (Frame::Attribute, ["additionalColumns"]) => {
                self.extra_table.clear();
                Frame::ExtraColumns
            }
            (Frame::ExtraColumns, ["columns"]) => self.column("", tag.line),
            _ => return None,
        })
    }

    fn element(&mut self, parent: Frame, kind: &str, name: &str, line: usize) -> Frame {
        let depth = match parent {
            Frame::Element(at) => self.form.elements.get(at).map_or(0, |e| e.depth + 1),
            _ => 0,
        };
        self.entries += 1;
        self.form.elements.push(Element {
            kind: kind.to_owned(),
            name: name.to_owned(),
            depth,
            line,
            ..Element::default()
        });
        Frame::Element(self.form.elements.len() - 1)
    }

    fn service(&mut self, parent: Frame, kind: &str, name: &str, line: usize) -> Frame {
        let frame = self.element(parent, kind, name, line);
        if let Some(element) = self.form.elements.last_mut() {
            element.service = true;
        }
        frame
    }

    /// EDT leaves the default `type` out; the class of `extInfo` still tells the kind of a group,
    /// of an addition or of a decoration. A `type` met before or after it wins.
    fn kind_of_ext_info(&mut self, at: usize, class: &str) {
        let Some(element) = self.form.elements.get_mut(at) else {
            return;
        };
        if !matches!(
            element.kind.as_str(),
            "FormGroup" | "Addition" | "Decoration"
        ) {
            return;
        }
        let kind = match local(class).strip_suffix("ExtInfo") {
            Some("PageGroup") => "Page",
            Some("PagesGroup") => "Pages",
            Some("PopupGroup") => "Popup",
            Some(kind) => kind,
            None => return,
        };
        kind.clone_into(&mut element.kind);
    }

    fn parameter(&mut self, name: &str, line: usize) -> Frame {
        self.entries += 1;
        self.form.parameters.push(Parameter {
            name: name.to_owned(),
            line,
            ..Parameter::default()
        });
        Frame::Parameter
    }

    fn attribute(&mut self, name: &str, line: usize) -> Frame {
        self.entries += 1;
        self.form.attributes.push(Attribute {
            name: name.to_owned(),
            line,
            ..Attribute::default()
        });
        Frame::Attribute
    }

    fn column(&mut self, name: &str, line: usize) -> Frame {
        if let Some(attribute) = self.form.attributes.last_mut() {
            self.entries += 1;
            attribute.columns.push(Column {
                name: name.to_owned(),
                table: self.extra_table.clone(),
                line,
                ..Column::default()
            });
        }
        Frame::Column
    }

    fn command(&mut self, name: &str, line: usize) -> Frame {
        self.entries += 1;
        self.form.commands.push(Command {
            name: name.to_owned(),
            line,
            ..Command::default()
        });
        Frame::Command
    }

    fn handlers(&mut self, owner: Owner) -> Option<&mut Vec<Handler>> {
        match owner {
            Owner::Form => Some(&mut self.form.events),
            Owner::Element(at) => self.form.elements.get_mut(at).map(|e| &mut e.events),
            Owner::Command => self.form.commands.last_mut().map(|c| &mut c.actions),
        }
    }

    fn add_handler(&mut self, owner: Owner, handler: Handler) {
        self.entries += 1;
        if let Some(handlers) = self.handlers(owner) {
            handlers.push(handler);
        }
    }

    /// Configurator names the event and the call type in the start tag.
    fn handler(&mut self, owner: Owner, tag: &Tag<'_>) -> Frame {
        let call_type = tag.attribute("callType");
        self.add_handler(
            owner,
            Handler {
                event: tag.attribute("name").to_owned(),
                call_type: (!call_type.is_empty()).then(|| call_type.to_owned()),
                line: tag.line,
                ..Handler::default()
            },
        );
        Frame::Handler(owner)
    }

    fn end(&mut self, path: &[String], value: &str) -> ControlFlow<()> {
        let level = path.len().saturating_sub(1);
        let Some(&(top, frame)) = self.stack.last() else {
            return ControlFlow::Continue(());
        };
        if level == top {
            self.stack.pop();
            // Configurator: the text of `Event` and `Action` is the procedure.
            if let Frame::Handler(owner) = frame {
                self.handler_property(owner, &["name"], value);
            }
            if self.stack.is_empty() {
                self.closed = true;
                return ControlFlow::Break(());
            }
            return ControlFlow::Continue(());
        }
        let rel = path.get(top + 1..).unwrap_or_default();
        if rel.len() <= 4 && !value.is_empty() {
            let rel: Vec<String> = rel.iter().map(|s| s.to_ascii_lowercase()).collect();
            let rel: Vec<&str> = rel.iter().map(String::as_str).collect();
            self.property(frame, &rel, value);
        }
        ControlFlow::Continue(())
    }

    /// One property (path below the frame, lowercase names) with its text.
    fn property(&mut self, frame: Frame, rel: &[&str], value: &str) {
        match frame {
            Frame::Form => self.form.title.property(rel, value),
            Frame::Element(at) => self.element_property(at, rel, value),
            Frame::Attribute => self.attribute_property(rel, value),
            Frame::ExtraColumns => self.table_property(rel, value),
            Frame::Column => self.column_property(rel, value),
            Frame::Command => self.command_property(rel, value),
            Frame::Parameter => self.parameter_property(rel, value),
            Frame::Handler(owner) => self.handler_property(owner, rel, value),
        }
    }

    fn element_property(&mut self, at: usize, rel: &[&str], value: &str) {
        let edt = self.format == DumpFormat::Edt;
        let Some(element) = self.form.elements.get_mut(at) else {
            return;
        };
        match rel {
            ["name"] => value.clone_into(&mut element.name),
            // EDT: the class is `FormField`, `FormGroup` or `Decoration`, the kind is here.
            ["type"] if edt && !element.service && element.kind != "Button" => {
                value.clone_into(&mut element.kind);
            }
            ["datapath"] | ["datapath", "segments"] => {
                push_path(&mut element.data_path, ".", value);
            }
            // EDT `MultiLanguageDataPath`: several paths, each with its own segments.
            ["datapath", "paths", "segments"] => push_path(&mut element.data_path, ", ", value),
            ["commandname"] => value.clone_into(&mut element.command),
            _ => element.title.property(rel, value),
        }
    }

    fn attribute_property(&mut self, rel: &[&str], value: &str) {
        let Some(attribute) = self.form.attributes.last_mut() else {
            return;
        };
        match rel {
            ["name"] => value.clone_into(&mut attribute.name),
            ["mainattribute" | "main"] => attribute.main = value == "true",
            // A dynamic list; the text of its query is not kept.
            ["settings" | "extinfo", "maintable"] => value.clone_into(&mut attribute.main_table),
            ["settings", "manualquery"] | ["extinfo", "customquery"] => {
                attribute.custom_query = value == "true";
            }
            _ => type_property(&mut attribute.types, rel, value),
        }
    }

    /// EDT names the table of added columns in `additionalColumns/tablePath`.
    fn table_property(&mut self, rel: &[&str], value: &str) {
        if rel == ["tablepath", "segments"] {
            value.clone_into(&mut self.extra_table);
        }
    }

    fn column_property(&mut self, rel: &[&str], value: &str) {
        let columns = self.form.attributes.last_mut().map(|a| &mut a.columns);
        let Some(column) = columns.and_then(|c| c.last_mut()) else {
            return;
        };
        match rel {
            ["name"] => value.clone_into(&mut column.name),
            _ => type_property(&mut column.types, rel, value),
        }
    }

    fn parameter_property(&mut self, rel: &[&str], value: &str) {
        let Some(parameter) = self.form.parameters.last_mut() else {
            return;
        };
        match rel {
            ["name"] => value.clone_into(&mut parameter.name),
            ["keyparameter"] => parameter.key = value == "true",
            _ => type_property(&mut parameter.types, rel, value),
        }
    }

    /// EDT keeps the action inside the command: `action/handler/name`.
    fn command_property(&mut self, rel: &[&str], value: &str) {
        match rel {
            ["name"] => {
                if let Some(command) = self.form.commands.last_mut() {
                    value.clone_into(&mut command.name);
                }
            }
            ["action", .., "name"] => {
                let line = self.form.commands.last().map_or(0, |c| c.line);
                self.add_handler(
                    Owner::Command,
                    Handler {
                        procedure: value.to_owned(),
                        line,
                        ..Handler::default()
                    },
                );
            }
            ["action", .., "calltype"] => {
                self.handler_property(Owner::Command, &["calltype"], value);
            }
            _ => {}
        }
    }

    fn handler_property(&mut self, owner: Owner, rel: &[&str], value: &str) {
        if value.is_empty() {
            return;
        }
        let Some(handler) = self.handlers(owner).and_then(|h| h.last_mut()) else {
            return;
        };
        match rel {
            ["event"] => value.clone_into(&mut handler.event),
            ["name"] => value.clone_into(&mut handler.procedure),
            ["calltype"] => handler.call_type = Some(value.to_owned()),
            _ => {}
        }
    }
}

/// `form:FormField` without its namespace prefix.
fn local(class: &str) -> &str {
    class.rsplit(':').next().unwrap_or(class)
}

fn push_path(path: &mut String, separator: &str, value: &str) {
    if !path.is_empty() {
        path.push_str(separator);
    }
    path.push_str(value);
}

fn is_service(kind: &str) -> bool {
    SERVICE.iter().any(|s| kind.eq_ignore_ascii_case(s))
}

/// Configurator `Type/…`, EDT `valueType/…`.
fn type_property(types: &mut TypeDesc, rel: &[&str], value: &str) {
    if let ["type" | "valuetype", rest @ ..] = rel {
        types.property(rest, value);
    }
}
