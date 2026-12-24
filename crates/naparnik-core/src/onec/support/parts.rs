//! What the description of an object says: its uuid, the objects in it and what is locked there
//! (attributes, tabular sections, commands, in an EDT project also forms and templates).
//!
//! The file may hold anything. A limited part of it is read, in one pass that keeps only the path
//! of the present element, and an answer that depends on the whole file is given only when it was
//! read to the end of its document element without an error: a cut, a mark of a git conflict or a
//! broken attribute may hide a lock.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::Path;

use super::super::DumpFormat;
use super::super::xml::{XmlNode, scan_strict};
use super::parse::{Rule, uuid};
use super::{head, occupied};
use crate::names::key;

/// A longer description is not read whole.
pub(super) const MAX_BYTES: u64 = 16 * 1024 * 1024;
/// The uuid of an object is at the start of its file.
const HEAD_BYTES: u64 = 64 * 1024;

/// What a description says about an object by its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Child {
    /// It is not in the description, which was read whole.
    Missing,
    /// It is there; without a uuid if it is only named, or described twice.
    Found(Option<u128>),
    /// The description is missing or was not read whole.
    Unread,
}

/// What a description has that is locked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parts {
    Free,
    Locked,
    /// Nothing was found, but the description was not read whole.
    Unread,
}

/// The one uuid of an element.
fn id_of(attributes: &[(String, String)]) -> Option<u128> {
    let mut ids = attributes.iter().filter(|(name, _)| name == "uuid");
    let (_, id) = ids.next()?;
    if ids.next().is_some() {
        return None;
    }
    uuid(id)
}

/// The class and the uuid of the object the file at `path` describes. Its start is enough.
pub(super) fn described(path: &Path, format: DumpFormat) -> Option<(String, Option<u128>)> {
    let bytes = head(path, HEAD_BYTES)?;
    let source = String::from_utf8_lossy(&bytes);
    let mut found = None;
    // After an error nothing was found.
    let _ = scan_strict(&source, |node| {
        let XmlNode::Start { path, attributes } = node else {
            return ControlFlow::Break(());
        };
        match (format, path) {
            (DumpFormat::Configurator, [root]) if root == "MetaDataObject" => {
                return ControlFlow::Continue(());
            }
            (DumpFormat::Configurator, [_, class]) | (DumpFormat::Edt, [class]) => {
                found = Some((class.clone(), id_of(attributes)));
            }
            _ => {}
        }
        ControlFlow::Break(())
    });
    found
}

/// The text of the description at `path`; `None` if there is none, or it is too long or no UTF-8.
fn read_whole(path: &Path) -> Option<String> {
    let bytes = head(path, MAX_BYTES + 1)?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Looks in the description at `owner`, of an object or of the configuration, for the object with
/// the directory `dir`.
pub(super) fn child(owner: &Path, dir: &Path, format: DumpFormat) -> Child {
    let Some(source) = read_whole(owner) else {
        return Child::Unread;
    };
    let last = |dir: &Path| dir.file_name().unwrap_or_default().display().to_string();
    let mut search = Search {
        format,
        collection: dir.parent().map(last).unwrap_or_default(),
        name: key(&last(dir)),
        id: None,
        found: None,
    };
    let walked = scan_strict(&source, |node| {
        search.step(node);
        ControlFlow::Continue(())
    });
    match (walked, search.found) {
        (Err(_), _) => Child::Unread,
        (Ok(()), Some(id)) => Child::Found(id),
        (Ok(()), None) => Child::Missing,
    }
}

struct Search {
    format: DumpFormat,
    collection: String,
    /// The [`key`] of the name.
    name: String,
    /// Of the present element of the collection.
    id: Option<u128>,
    found: Option<Option<u128>>,
}

impl Search {
    fn step(&mut self, node: XmlNode<'_>) {
        let (XmlNode::Start { path, .. } | XmlNode::End { path, .. }) = node;
        let Some(below) = self.below(path) else {
            return;
        };
        match (node, below) {
            (XmlNode::Start { attributes, .. }, []) => self.id = id_of(attributes),
            // Only named: `<Form>F</Form>`, `<catalogs>Catalog.X</catalogs>`.
            (XmlNode::End { text, .. }, []) => {
                self.named(text.rsplit('.').next().unwrap_or(text));
            }
            (XmlNode::End { text, .. }, [field]) if field == "name" => self.named(text),
            (XmlNode::End { text, .. }, [_, field]) if field == "Name" => self.named(text),
            _ => {}
        }
    }

    /// The rest of `path` below an element of the collection.
    fn below<'a>(&self, path: &'a [String]) -> Option<&'a [String]> {
        let (element, below) = match (self.format, path) {
            (DumpFormat::Configurator, [_, _, list, element, below @ ..])
                if list == "ChildObjects" =>
            {
                (element, below)
            }
            (DumpFormat::Edt, [_, element, below @ ..]) => (element, below),
            _ => return None,
        };
        is_of(element, &self.collection).then_some(below)
    }

    fn named(&mut self, name: &str) {
        if key(name.trim()) == self.name {
            let first = self.found.is_none();
            self.found = Some(self.id.filter(|_| first));
        }
    }
}

/// `element` may be one of `collection`: `Catalog` of `Catalogs`, `ChartOfAccounts` of
/// `ChartsOfAccounts`. The start is compared: a wrong match is one question more, a missed one
/// would be a lock overlooked.
fn is_of(element: &str, collection: &str) -> bool {
    let same = element.bytes().zip(collection.bytes());
    let same = same.take_while(|(a, b)| a.eq_ignore_ascii_case(b)).count();
    same >= element.len().min(5)
}

/// Whether `rules` lock something described in the file at `path`; a new file has nothing.
pub(super) fn locked_parts(path: &Path, rules: &HashMap<u128, Rule>) -> Parts {
    if !occupied(path) {
        return Parts::Free;
    }
    let Some(source) = read_whole(path) else {
        return Parts::Unread;
    };
    let mut parts = Parts::Free;
    let walked = scan_strict(&source, |node| {
        let XmlNode::Start { attributes, .. } = node else {
            return ControlFlow::Continue(());
        };
        for (_, id) in attributes.iter().filter(|(name, _)| name == "uuid") {
            parts = match uuid(id) {
                None => Parts::Unread,
                Some(id) if rules.get(&id) == Some(&Rule::Locked) => Parts::Locked,
                Some(_) => continue,
            };
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    if walked.is_err() {
        return Parts::Unread;
    }
    parts
}
