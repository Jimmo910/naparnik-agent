//! A reader of `Configuration.distr` of 1C:EDT, an XML of the vendor support. The names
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

use super::super::xml::{XmlNode, scan_strict};
use super::parse::{MAX_RECORDS, Rule, Support, add_rule, uuid};

const ROOT: &str = "DistributionSupport";
const VENDOR: &str = "parentConfigurationInfos";
const FORMAT: &str = "6";
/// The elements known here are three deep.
const MAX_DEPTH: usize = 16;

pub(super) fn parse(text: &str) -> Support {
    let mut reading = Reading::default();
    let mut known = true;
    // An attribute or an element that cannot be read may be a lock; a cut file is an error too.
    let walked = scan_strict(text, |node| {
        known = reading.step(node).is_some();
        if known {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    });
    if walked.is_err() || !known {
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
    /// The items about an object of this configuration.
    objects: u32,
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
            XmlNode::End { path, .. } => return self.end(path),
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

    fn end(&mut self, path: &[String]) -> Option<()> {
        if let [_, vendor] = path
            && vendor == VENDOR
        {
            let delivery = std::mem::take(&mut self.delivery);
            // A vendor of nothing: his objects may be written in a way not known here.
            if delivery.objects == 0 && !self.closed {
                return None;
            }
            delivery.close(&mut self.rules);
        }
        Some(())
    }

    fn root(&mut self, name: &str, attributes: &[(String, String)]) -> Option<()> {
        let version = value(attributes, "version").unwrap_or(FORMAT);
        if name != ROOT || version != FORMAT {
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
        self.delivery.objects += 1;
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
