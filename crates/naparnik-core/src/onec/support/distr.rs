//! A tolerant reader of `Configuration.distr` of 1C:EDT, an XML of the vendor support. The names
//! of its elements come from the public collection of schemas
//! <https://github.com/yellow-hammer/namespace-forest> and from public sample files
//! (docs/ARCHITECTURE.md, `onec::support`):
//! a `parentConfigurationInfos` for each vendor with `items`, where `userId` is the uuid of the
//! object. EDT leaves default values out: no `userMode` is a locked object.
//!
//! `used` has no default in the model before EDT 2026.2 and `false` is not written there, while
//! EDT 2026.2 writes it nowhere. So it is read by the vendor: if an item of his has `used="true"`,
//! one without it is off support, else it is on support.

use std::collections::HashMap;
use std::ops::ControlFlow;

use super::super::xml::{XmlNode, scan};
use super::parse::{MAX_RECORDS, Rule, Support, add_rule, uuid};

const ROOT: &str = "DistributionSupport";
const VENDOR: &str = "parentConfigurationInfos";
const FORMAT: &str = "6";
/// The elements known here are three deep.
const MAX_DEPTH: usize = 16;

pub(super) fn parse(text: &str) -> Support {
    let mut reading = Reading::default();
    let mut known = true;
    let walked = scan(text, |node| {
        known = reading.step(node).is_some();
        if known {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    });
    // Without the end of the root element the file is cut.
    if walked.is_err() || !known || !reading.ended {
        return Support::Unknown;
    }
    if !reading.on_support {
        return Support::Absent;
    }
    if reading.closed {
        return Support::Closed;
    }
    Support::Rules(reading.rules)
}

#[derive(Default)]
struct Reading {
    closed: bool,
    /// There is a vendor.
    on_support: bool,
    ended: bool,
    records: u32,
    rules: HashMap<u128, Rule>,
    /// Of the vendor being read.
    delivery: Delivery,
}

/// What waits for the end of a vendor: until then its way of writing `used` is not known.
#[derive(Default)]
struct Delivery {
    /// An item has `used="true"`.
    marked: bool,
    /// The items without `used`.
    unmarked: Vec<(u128, Rule)>,
}

impl Delivery {
    fn close(self, rules: &mut HashMap<u128, Rule>) {
        for (object, rule) in self.unmarked {
            let rule = if self.marked { Rule::Removed } else { rule };
            add_rule(rules, object, rule);
        }
    }
}

impl Reading {
    /// `None`: not the format known here.
    fn step(&mut self, node: XmlNode<'_>) -> Option<()> {
        let (path, attributes) = match node {
            XmlNode::Start { path, attributes } => (path, attributes),
            XmlNode::End { path, .. } => {
                self.end(path);
                return Some(());
            }
        };
        match path {
            [root] => self.root(root, attributes),
            [_, vendor] if vendor == VENDOR => {
                self.on_support = true;
                Some(())
            }
            [_, vendor, item] if vendor == VENDOR && item == "items" => self.item(attributes),
            _ => (path.len() <= MAX_DEPTH).then_some(()),
        }
    }

    fn end(&mut self, path: &[String]) {
        self.ended = path.len() == 1;
        if let [_, vendor] = path
            && vendor == VENDOR
        {
            std::mem::take(&mut self.delivery).close(&mut self.rules);
        }
    }

    fn root(&mut self, name: &str, attributes: &[(String, String)]) -> Option<()> {
        let version = value(attributes, "version").unwrap_or(FORMAT);
        if self.ended || name != ROOT || version != FORMAT {
            return None;
        }
        self.closed = match value(attributes, "fileState") {
            None | Some("Normal") => false,
            Some("Distributive") => true,
            Some(_) => return None,
        };
        Some(())
    }

    fn item(&mut self, attributes: &[(String, String)]) -> Option<()> {
        self.records += 1;
        if self.records > MAX_RECORDS {
            return None;
        }
        let rule = match value(attributes, "userMode") {
            None | Some("ChangesNotAllowed") => Rule::Locked,
            Some("ChangesAllowed") => Rule::Editable,
            Some("Cancelled") => Rule::Removed,
            Some(_) => return None,
        };
        let used = match value(attributes, "used") {
            None => None,
            Some("true" | "1") => Some(true),
            Some("false" | "0") => Some(false),
            Some(_) => return None,
        };
        self.delivery.marked |= used == Some(true);
        // Without a uuid it is about no object of this configuration.
        let Some(object) = value(attributes, "userId") else {
            return Some(());
        };
        let object = uuid(object)?;
        match used {
            None => self.delivery.unmarked.push((object, rule)),
            Some(true) => add_rule(&mut self.rules, object, rule),
            Some(false) => add_rule(&mut self.rules, object, Rule::Removed),
        }
        Some(())
    }
}

fn value<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let found = attributes.iter().find(|(known, _)| known == name);
    found.map(|(_, value)| value.as_str())
}
