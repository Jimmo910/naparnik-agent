//! A small streaming walk over an XML document with `quick-xml`: no DTD, no external entities
//! (`quick-xml` never loads them; only the five predefined entities and character references
//! are resolved, any other `&name;` is dropped, or is an error for a strict walk).
//!
//! The walk reports element starts and element ends with the element's own text, each with the
//! path of local names (namespace prefixes removed) from the document element down. 1C dumps
//! keep data in leaf elements, so mixed content is not supported: the text of an element is the
//! text seen since its last child ended.

use std::ops::ControlFlow;

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;

/// One step of [`scan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmlNode<'a> {
    /// An element starts; `path` ends with its local name.
    Start {
        path: &'a [String],
        /// The attributes, as `(local name, unescaped value)`.
        attributes: &'a [(String, String)],
    },
    /// An element ends; `text` is its text content (trimmed of nothing; entities resolved).
    End { path: &'a [String], text: &'a str },
}

/// A malformed document: the reader's message and the byte position.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message} (byte {position})")]
pub struct XmlError {
    pub message: String,
    pub position: u64,
}

/// Walks `xml` and calls `on` for every element start and end, until the end of the document
/// or until `on` breaks. A UTF-8 BOM at the start is skipped. Returns an error for a malformed
/// document (also for one cut short, so a caller reading only the head of a file ignores it).
pub fn scan(xml: &str, mut on: impl FnMut(XmlNode<'_>) -> ControlFlow<()>) -> Result<(), XmlError> {
    scan_at(xml, |node, _| on(node))
}

/// [`scan`] that also tells where the tag of each node ends: the byte offset in `xml` without
/// its BOM.
pub fn scan_at(
    xml: &str,
    mut on: impl FnMut(XmlNode<'_>, usize) -> ControlFlow<()>,
) -> Result<(), XmlError> {
    walk(xml, Walk::default(), &mut on)
}

/// [`scan`] for a caller that must know that nothing was overlooked: also an error is what the
/// other one drops (an attribute that cannot be read or is repeated, an unknown entity), text or a
/// second element beside the document element, and a document that ends before its element does.
pub(crate) fn scan_strict(
    xml: &str,
    mut on: impl FnMut(XmlNode<'_>) -> ControlFlow<()>,
) -> Result<(), XmlError> {
    let strict = Walk {
        strict: true,
        ..Walk::default()
    };
    walk(xml, strict, &mut |node, _| on(node))
}

fn walk(
    xml: &str,
    mut walk: Walk,
    on: &mut dyn FnMut(XmlNode<'_>, usize) -> ControlFlow<()>,
) -> Result<(), XmlError> {
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let mut reader = Reader::from_str(xml);
    loop {
        let event = reader.read_event().map_err(|e| XmlError {
            message: e.to_string(),
            position: reader.error_position(),
        })?;
        let position = reader.buffer_position();
        let at = usize::try_from(position).unwrap_or(usize::MAX);
        let flow = walk.step(event, &mut |node: XmlNode<'_>| on(node, at));
        if let Some(message) = walk.fault.take() {
            return Err(XmlError { message, position });
        }
        if flow.is_break() {
            return Ok(());
        }
    }
}

/// What a walk keeps between events.
#[derive(Default)]
struct Walk {
    path: Vec<String>,
    attributes: Vec<(String, String)>,
    text: String,
    /// The document element has started.
    rooted: bool,
    /// Of [`scan_strict`].
    strict: bool,
    fault: Option<String>,
}

impl Walk {
    /// Something a strict walk ends at with an error and another one overlooks.
    fn fault(&mut self, message: &str) -> ControlFlow<()> {
        if !self.strict {
            return ControlFlow::Continue(());
        }
        self.fault = Some(message.to_owned());
        ControlFlow::Break(())
    }

    fn text(&mut self, text: &str) -> ControlFlow<()> {
        if self.path.is_empty() && !text.trim().is_empty() {
            self.fault("text outside the document element")?;
        }
        self.text.push_str(text);
        ControlFlow::Continue(())
    }

    /// One event of the reader; breaks at the end of the document or when `on` does.
    fn step(
        &mut self,
        event: Event<'_>,
        on: &mut dyn FnMut(XmlNode<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        match event {
            Event::Start(start) => self.start(&start, on),
            Event::Empty(start) => {
                self.start(&start, on)?;
                self.end(on)
            }
            Event::Text(t) => self.text(&t.xml10_content()),
            Event::CData(c) => self.text(&c.xml10_content()),
            Event::GeneralRef(r) => {
                let reference = format!("&{};", r.into_inner());
                match quick_xml::escape::unescape(&reference) {
                    Ok(resolved) => self.text(&resolved),
                    Err(_) => self.fault("an unknown entity"),
                }
            }
            Event::End(_) => self.end(on),
            Event::Eof => {
                if !self.rooted || !self.path.is_empty() {
                    self.fault("the document is cut short")?;
                }
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        }
    }

    fn start(
        &mut self,
        start: &BytesStart<'_>,
        on: &mut dyn FnMut(XmlNode<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        if self.path.is_empty() && std::mem::replace(&mut self.rooted, true) {
            self.fault("a second document element")?;
        }
        self.path.push(start.local_name().as_ref().to_owned());
        self.attributes.clear();
        for attr in start.attributes().with_checks(self.strict) {
            let Ok(attr) = attr else {
                self.fault("a malformed attribute")?;
                continue;
            };
            let value = match attr.normalized_value(XmlVersion::Implicit1_0) {
                Ok(value) => value.into_owned(),
                Err(_) => {
                    self.fault("a malformed value of an attribute")?;
                    attr.value.to_string()
                }
            };
            self.attributes
                .push((attr.key.local_name().as_ref().to_owned(), value));
        }
        self.text.clear();
        on(XmlNode::Start {
            path: &self.path,
            attributes: &self.attributes,
        })
    }

    fn end(&mut self, on: &mut dyn FnMut(XmlNode<'_>) -> ControlFlow<()>) -> ControlFlow<()> {
        on(XmlNode::End {
            path: &self.path,
            text: &self.text,
        })?;
        self.path.pop();
        self.text.clear();
        ControlFlow::Continue(())
    }
}
