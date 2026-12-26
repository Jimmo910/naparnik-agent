//! Metadata objects read from both dump formats into one shape.
//!
//! Configurator: `<Kind>/<Name>.xml` with `MetaDataObject/<Kind>/Properties` and
//! `ChildObjects/<Attribute|TabularSection|Form|…>`; EDT: `src/<Kind>/<Name>/<Name>.mdo` with
//! the properties as direct children (`name`, `synonym/key|value`, `attributes`, `forms`, …).

mod model_text;
mod props;
mod text;

use std::ops::ControlFlow;

use naparnik_core::onec::DumpFormat;
use naparnik_core::onec::xml::{XmlError, XmlNode, scan};

use super::kinds::{self, Kind};

/// What a child of an object is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Attribute,
    Dimension,
    Resource,
    AddressingAttribute,
    TabularSection,
    EnumValue,
    Form,
    Command,
    Template,
}

impl Category {
    /// Every category, in the order of the output.
    pub const ALL: [Category; 9] = [
        Category::Attribute,
        Category::Dimension,
        Category::Resource,
        Category::AddressingAttribute,
        Category::TabularSection,
        Category::EnumValue,
        Category::Form,
        Category::Command,
        Category::Template,
    ];

    /// The category of a child element: Configurator (`Attribute`) or EDT (`attributes`).
    fn of(tag: &str) -> Option<Self> {
        Some(match tag.to_ascii_lowercase().as_str() {
            "attribute" | "attributes" => Self::Attribute,
            "dimension" | "dimensions" => Self::Dimension,
            "resource" | "resources" => Self::Resource,
            "addressingattribute" | "addressingattributes" => Self::AddressingAttribute,
            "tabularsection" | "tabularsections" => Self::TabularSection,
            "enumvalue" | "enumvalues" => Self::EnumValue,
            "form" | "forms" => Self::Form,
            "command" | "commands" => Self::Command,
            "template" | "templates" => Self::Template,
            _ => return None,
        })
    }
}

/// The type of an attribute: type names as written plus the qualifiers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeDesc {
    pub names: Vec<String>,
    pub string_length: Option<String>,
    pub digits: Option<String>,
    pub fraction: Option<String>,
    pub date_fractions: Option<String>,
}

impl TypeDesc {
    /// One property below the type element of a description, in lowercase names.
    pub(super) fn property(&mut self, rel: &[&str], value: &str) {
        let value = value.to_owned();
        match rel {
            ["type" | "typeset" | "types"] if !value.is_empty() => self.names.push(value),
            ["stringqualifiers", "length"] => self.string_length = Some(value),
            ["numberqualifiers", "digits" | "precision"] => self.digits = Some(value),
            ["numberqualifiers", "fractiondigits" | "scale"] => self.fraction = Some(value),
            ["datequalifiers", "datefractions"] => self.date_fractions = Some(value),
            _ => {}
        }
    }

    /// In 1C terms, the same for both formats: `Строка(25)`, `Число(15, 2)`,
    /// `СправочникСсылка.Контрагенты`, several types joined with `, `.
    pub fn describe(&self) -> String {
        self.names
            .iter()
            .map(|name| self.one(name))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn one(&self, raw: &str) -> String {
        // `xs:string`, `cfg:CatalogRef.X`, `v8:UUID`: drop the namespace prefix.
        let name = match raw.split_once(':') {
            Some((prefix, rest)) if !prefix.contains('.') => rest,
            _ => raw,
        };
        match name {
            "string" | "String" => match self.string_length.as_deref().map(str::trim) {
                Some(len) if !len.is_empty() && len != "0" => format!("Строка({len})"),
                _ => "Строка".to_owned(),
            },
            "decimal" | "Number" => match (&self.digits, &self.fraction) {
                (Some(d), f) => format!(
                    "Число({}, {})",
                    d.trim(),
                    f.as_deref().unwrap_or("0").trim()
                ),
                (None, _) => "Число".to_owned(),
            },
            "boolean" | "Boolean" => "Булево".to_owned(),
            "dateTime" | "Date" => match self.date_fractions.as_deref() {
                Some("Date") => "Дата (дата)".to_owned(),
                Some("Time") => "Дата (время)".to_owned(),
                Some("DateTime") => "Дата (дата и время)".to_owned(),
                _ => "Дата".to_owned(),
            },
            "base64Binary" | "BinaryData" => "ДвоичныеДанные".to_owned(),
            "ValueStorage" => "ХранилищеЗначения".to_owned(),
            "UUID" => "УникальныйИдентификатор".to_owned(),
            other => match other.split_once('.') {
                Some((prefix, rest)) => format!("{}.{rest}", ref_kind(prefix)),
                None => text::collection_type(other).unwrap_or(other).to_owned(),
            },
        }
    }
}

/// `CatalogRef` -> `СправочникСсылка` and the like; unknown prefixes stay.
fn ref_kind(prefix: &str) -> String {
    for (suffix, russian) in [
        ("Ref", "Ссылка"),
        ("Object", "Объект"),
        ("Manager", "Менеджер"),
        ("RecordSet", text::RECORD_SET),
    ] {
        if let Some(base) = prefix.strip_suffix(suffix)
            && let Some(kind) = kinds::by_english(base)
        {
            return format!("{}{russian}", kind.russian);
        }
    }
    match prefix {
        "DefinedType" => "ОпределяемыйТип".to_owned(),
        "Characteristic" => "Характеристика".to_owned(),
        other => other.to_owned(),
    }
}

/// An object or one of its children.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Node {
    /// `None` for the object itself.
    pub category: Option<Category>,
    pub name: String,
    pub synonym: Option<String>,
    pub comment: Option<String>,
    /// `ObjectBelonging` (`Adopted` for an object an extension takes over).
    pub belonging: Option<String>,
    pub type_desc: TypeDesc,
    pub children: Vec<Node>,
    /// What decides where code goes; filled for the object itself only.
    pub(super) props: props::Props,
    /// The language of the synonym entry being read, and whether the kept one is Russian.
    lang: String,
    synonym_ru: bool,
}

impl Node {
    /// The children of one category, in file order.
    pub fn of(&self, category: Category) -> impl Iterator<Item = &Node> {
        self.children
            .iter()
            .filter(move |c| c.category == Some(category))
    }

    fn set_synonym(&mut self, value: &str) {
        let value = value.trim();
        if value.is_empty() {
            return;
        }
        let ru = self.lang.trim() == "ru";
        if self.synonym.is_none() || (ru && !self.synonym_ru) {
            self.synonym = Some(value.to_owned());
            self.synonym_ru = ru;
        }
    }

    /// One property (path below the node, lowercase names) with its text.
    fn property(&mut self, rel: &[String], text: &str) {
        let rel: Vec<String> = rel.iter().map(|s| s.to_ascii_lowercase()).collect();
        let rel: Vec<&str> = rel.iter().map(String::as_str).collect();
        let value = text.trim();
        match rel.as_slice() {
            ["name"] => self.name = value.to_owned(),
            ["synonym", "item", "lang"] | ["synonym", "key"] => self.lang = value.to_owned(),
            ["synonym", "item", "content"] | ["synonym", "value"] => self.set_synonym(value),
            ["comment"] if !value.is_empty() => self.comment = Some(value.to_owned()),
            ["objectbelonging"] => self.belonging = Some(value.to_owned()),
            ["type", rest @ ..] => self.type_desc.property(rest, value),
            other if self.category.is_none() => self.props.property(other, value),
            _ => {}
        }
    }
}

/// How much of an object file to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Depth {
    /// Everything.
    Full,
    /// The object's own name, synonym and belonging (stops early; for lists).
    Header,
}

/// Only direct properties can mark the transition from the header to the rest of the object.
fn ends_header(format: DumpFormat, rel: &[String]) -> bool {
    match (format, rel) {
        (DumpFormat::Configurator, [group, tag]) if group == "Properties" => !matches!(
            tag.as_str(),
            "Name" | "Synonym" | "Comment" | "ObjectBelonging" | "ExtendedConfigurationObject"
        ),
        (DumpFormat::Edt, [tag]) => !matches!(
            tag.as_str(),
            "producedTypes"
                | "name"
                | "synonym"
                | "comment"
                | "objectBelonging"
                | "extendedConfigurationObject"
        ),
        _ => false,
    }
}

/// Parses an object file. A document cut short before the requested depth gives an error.
pub fn parse_object(text: &str, format: DumpFormat, depth: Depth) -> Result<Node, XmlError> {
    match scan_object(text, format, depth) {
        ObjectScan::Complete(node) => Ok(node),
        ObjectScan::Incomplete { error, .. } => Err(error),
    }
}

/// Only a caller reading a file prefix can use the properties seen before a cut.
pub(super) enum ObjectScan {
    Complete(Node),
    Incomplete {
        partial: Option<Node>,
        error: XmlError,
    },
}

pub(super) fn scan_object(text: &str, format: DumpFormat, depth: Depth) -> ObjectScan {
    // The object element: `MetaDataObject/<Kind>` (Configurator) or the document element (EDT).
    let object_depth = usize::from(format == DumpFormat::Configurator);
    let mut stack: Vec<(usize, Node)> = Vec::new();
    let mut done: Option<Node> = None;
    let result = scan(text, |node| {
        match node {
            XmlNode::Start { path, .. } => {
                let level = path.len() - 1;
                let Some((top_level, top)) = stack.last() else {
                    if level == object_depth {
                        stack.push((level, Node::default()));
                    }
                    return ControlFlow::Continue(());
                };
                let rel = &path[top_level + 1..];
                let child = match format {
                    DumpFormat::Configurator => match rel {
                        [group, tag] if group == "ChildObjects" => Category::of(tag),
                        _ => None,
                    },
                    DumpFormat::Edt => match rel {
                        [tag] => Category::of(tag),
                        _ => None,
                    },
                };
                if depth == Depth::Header
                    && stack.len() == 1
                    && !top.name.is_empty()
                    && ends_header(format, rel)
                {
                    done = stack.pop().map(|(_, node)| node);
                    return ControlFlow::Break(());
                }
                if let Some(category) = child {
                    stack.push((
                        level,
                        Node {
                            category: Some(category),
                            ..Node::default()
                        },
                    ));
                }
            }
            XmlNode::End { path, text } => {
                let level = path.len() - 1;
                let Some((top_level, top)) = stack.last_mut() else {
                    return ControlFlow::Continue(());
                };
                if level == *top_level {
                    let Some((_, mut finished)) = stack.pop() else {
                        return ControlFlow::Continue(());
                    };
                    // `<Form>ФормаЭлемента</Form>` in Configurator `ChildObjects`.
                    if finished.name.is_empty() {
                        finished.name = text.trim().to_owned();
                    }
                    match stack.last_mut() {
                        Some((_, parent)) => parent.children.push(finished),
                        None => {
                            done = Some(finished);
                            return ControlFlow::Break(());
                        }
                    }
                    return ControlFlow::Continue(());
                }
                let rel = &path[*top_level + 1..];
                let rel = match format {
                    DumpFormat::Configurator => match rel.split_first() {
                        Some((first, rest)) if first == "Properties" => rest,
                        _ => return ControlFlow::Continue(()),
                    },
                    DumpFormat::Edt => rel,
                };
                if rel.is_empty() {
                    // `</Properties>` of the object: the header is complete.
                    if depth == Depth::Header && stack.len() == 1 {
                        done = stack.pop().map(|(_, node)| node);
                        return ControlFlow::Break(());
                    }
                    return ControlFlow::Continue(());
                }
                top.property(rel, text);
            }
        }
        ControlFlow::Continue(())
    });
    if let Some(node) = done {
        return ObjectScan::Complete(node);
    }
    ObjectScan::Incomplete {
        partial: stack.into_iter().next().map(|(_, node)| node),
        error: result.err().unwrap_or_else(|| XmlError {
            message: crate::model_text::ONEC_NO_OBJECT.to_owned(),
            position: text.len() as u64,
        }),
    }
}

/// One entry of a configuration's object list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub kind: Kind,
    pub name: String,
    /// EDT keeps languages in the configuration. Other objects have their own files.
    pub(super) inline: Option<Box<Node>>,
}

impl Listed {
    pub(super) fn separate(kind: Kind, name: &str) -> Self {
        Self {
            kind,
            name: name.to_owned(),
            inline: None,
        }
    }
}

/// One closing tag in an EDT configuration. Only collection entries list objects:
/// properties such as `<defaultRoles>Role.Имя</defaultRoles>` merely refer to them.
fn edt_entry(path: &[String], text: &str, language: &mut Node) -> Option<Listed> {
    let [_, element, rel @ ..] = path else {
        return None;
    };
    if element == "languages" {
        if !rel.is_empty() {
            language.property(rel, text);
            return None;
        }
        let node = std::mem::take(language);
        return (!node.name.is_empty()).then(|| Listed {
            kind: kinds::LANGUAGE,
            name: node.name.clone(),
            inline: Some(Box::new(node)),
        });
    }
    if !rel.is_empty() {
        return None;
    }
    let kind = kinds::by_edt_element(element)?;
    let (prefix, name) = text.trim().split_once('.')?;
    (prefix == kind.english && !name.is_empty()).then(|| Listed::separate(kind, name))
}

/// The objects listed in `Configuration.xml` (`ChildObjects`) or EDT `Configuration.mdo`
/// (`<catalogs>Catalog.Имя</catalogs>`, `<languages><name>Имя</name>…</languages>`), in file
/// order; unknown kinds are skipped.
pub fn parse_configuration(text: &str, format: DumpFormat) -> Result<Vec<Listed>, XmlError> {
    let mut out = Vec::new();
    let mut language = Node::default();
    let mut open = 0usize;
    let mut seen = false;
    scan(text, |node| {
        if let XmlNode::Start { .. } = node {
            open += 1;
            seen = true;
        }
        if let XmlNode::End { path, text } = node {
            open = open.saturating_sub(1);
            let name = text.trim();
            match format {
                DumpFormat::Configurator => {
                    if let [_, _, group, tag] = path
                        && group == "ChildObjects"
                        && !name.is_empty()
                        && let Some(kind) = kinds::by_english(tag)
                    {
                        out.push(Listed::separate(kind, name));
                    }
                }
                DumpFormat::Edt => out.extend(edt_entry(path, text, &mut language)),
            }
        }
        ControlFlow::Continue(())
    })?;
    if open > 0 || !seen {
        // Cut short (or empty): the list would be silently incomplete.
        return Err(XmlError {
            message: crate::model_text::ONEC_XML_CUT.to_owned(),
            position: text.len() as u64,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_read_the_same_in_both_formats() {
        let t = |names: &[&str], len: Option<&str>, digits: Option<&str>, frac: Option<&str>| {
            TypeDesc {
                names: names.iter().map(|s| (*s).to_owned()).collect(),
                string_length: len.map(str::to_owned),
                digits: digits.map(str::to_owned),
                fraction: frac.map(str::to_owned),
                date_fractions: None,
            }
            .describe()
        };
        assert_eq!(t(&["xs:string"], Some("25"), None, None), "Строка(25)");
        assert_eq!(t(&["String"], Some("25"), None, None), "Строка(25)");
        assert_eq!(t(&["xs:string"], Some("0"), None, None), "Строка");
        assert_eq!(t(&["String"], None, None, None), "Строка");
        assert_eq!(
            t(&["xs:decimal"], None, Some("15"), Some("2")),
            "Число(15, 2)"
        );
        assert_eq!(t(&["Number"], None, Some("10"), None), "Число(10, 0)");
        assert_eq!(
            t(
                &["cfg:CatalogRef.Контрагенты", "xs:boolean"],
                None,
                None,
                None
            ),
            "СправочникСсылка.Контрагенты, Булево"
        );
        assert_eq!(
            t(&["DocumentRef.Заказ"], None, None, None),
            "ДокументСсылка.Заказ"
        );
        assert_eq!(
            t(&["cfg:DefinedType.Деньги"], None, None, None),
            "ОпределяемыйТип.Деньги"
        );
        // Collection types: the Configurator and the EDT names.
        for (names, russian) in [
            (["v8:ValueListType", "ValueList"], "СписокЗначений"),
            (["v8:ValueTable", "ValueTable"], "ТаблицаЗначений"),
            (["v8:ValueTree", "ValueTree"], "ДеревоЗначений"),
            (["cfg:DynamicList", "DynamicList"], "ДинамическийСписок"),
        ] {
            for name in names {
                assert_eq!(t(&[name], None, None, None), russian);
            }
        }
        assert_eq!(
            t(&["v8:StandardPeriod"], None, None, None),
            "StandardPeriod"
        );
    }

    #[test]
    fn an_edt_comment_can_precede_the_adoption_mark() {
        let xml = "<Catalog><name>Stock</name><comment>Sample</comment>\
                   <objectBelonging>Adopted</objectBelonging></Catalog>";
        let node = parse_object(xml, DumpFormat::Edt, Depth::Header).unwrap();
        assert_eq!(node.belonging.as_deref(), Some("Adopted"));
    }

    #[test]
    fn malformed_documents_are_errors() {
        let bad = "<MetaDataObject><Catalog><Properties><Name>А</Name></Catalog>";
        assert!(parse_object(bad, DumpFormat::Configurator, Depth::Full).is_err());
        assert!(parse_configuration("<a><b></a>", DumpFormat::Edt).is_err());
        assert!(parse_object("", DumpFormat::Edt, Depth::Full).is_err());
    }
}
