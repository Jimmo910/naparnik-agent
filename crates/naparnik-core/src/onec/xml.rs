//! A small streaming walk over an XML document with `quick-xml`: no DTD, no external entities
//! (`quick-xml` never loads them; only the five predefined entities and character references
//! are resolved, any other `&name;` is dropped).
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
    let xml = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let mut reader = Reader::from_str(xml);
    let mut walk = Walk::default();
    loop {
        let event = reader.read_event().map_err(|e| XmlError {
            message: e.to_string(),
            position: reader.error_position(),
        })?;
        let at = usize::try_from(reader.buffer_position()).unwrap_or(usize::MAX);
        if walk
            .step(event, &mut |node: XmlNode<'_>| on(node, at))
            .is_break()
        {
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
}

impl Walk {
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
            Event::Text(t) => {
                self.text.push_str(&t.xml10_content());
                ControlFlow::Continue(())
            }
            Event::GeneralRef(r) => {
                let reference = format!("&{};", r.into_inner());
                if let Ok(resolved) = quick_xml::escape::unescape(&reference) {
                    self.text.push_str(&resolved);
                }
                ControlFlow::Continue(())
            }
            Event::End(_) => self.end(on),
            Event::Eof => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    }

    fn start(
        &mut self,
        start: &BytesStart<'_>,
        on: &mut dyn FnMut(XmlNode<'_>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        self.path.push(start.local_name().as_ref().to_owned());
        self.attributes.clear();
        for attr in start.attributes().with_checks(false).flatten() {
            let value = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_or_else(|_| attr.value.to_string(), |v| v.into_owned());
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
