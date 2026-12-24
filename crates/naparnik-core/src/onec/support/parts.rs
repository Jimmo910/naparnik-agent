//! What is described inside the file of an object and has a rule of its own: attributes, tabular
//! sections, commands, in an EDT project also forms and templates. The file may hold anything: a
//! limited part of it is read, in one pass that keeps only the path of the present element.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use super::super::xml::{XmlNode, scan};
use super::head;
use super::parse::{Rule, uuid};
use super::places::is_named;

/// No more of a description is searched.
pub(super) const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// The file of a Configurator dump that describes the object with the directory `dir`.
pub(super) fn beside(dir: &Path) -> PathBuf {
    let mut name = dir.as_os_str().to_owned();
    name.push(".xml");
    PathBuf::from(name)
}

pub(super) fn id_of(attributes: &[(String, String)]) -> Option<u128> {
    let id = attributes.iter().find(|(name, _)| name == "uuid");
    id.and_then(|(_, id)| uuid(id))
}

/// The class and the uuid of the command with the directory `Catalogs/X/Commands/C` of a
/// Configurator dump: it is described in `Catalogs/X.xml`.
pub(super) fn command(dir: &Path) -> Option<(String, Option<u128>)> {
    const CLASS: &str = "Command";
    let collection = dir.parent()?;
    if !is_named(collection.file_name(), "Commands") {
        return None;
    }
    let name = dir.file_name()?.to_str()?.to_lowercase();
    let bytes = head(&beside(collection.parent()?), MAX_BYTES)?;
    let source = String::from_utf8_lossy(&bytes);
    let mut id = None;
    let mut found = None;
    // What was read of a broken or a cut file is used.
    let _ = scan(&source, |node| {
        match node {
            XmlNode::Start {
                path: [_, _, _, class],
                attributes,
            } if class == CLASS => id = id_of(attributes),
            XmlNode::End {
                path: [_, _, _, class, _, field],
                text,
            } if class == CLASS && field == "Name" && text.trim().to_lowercase() == name => {
                found = Some((CLASS.to_owned(), id));
                return ControlFlow::Break(());
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    found
}

/// Whether `rules` lock something described in the file at `path`. A file too long to be read
/// whole may hide such a part, so it counts as one that has it.
pub(super) fn any_locked(path: &Path, rules: &HashMap<u128, Rule>) -> bool {
    let Some(bytes) = head(path, MAX_BYTES + 1) else {
        return false;
    };
    if bytes.len() as u64 > MAX_BYTES {
        return true;
    }
    let source = String::from_utf8_lossy(&bytes);
    let mut found = false;
    let _ = scan(&source, |node| {
        if let XmlNode::Start { attributes, .. } = node {
            let rule = id_of(attributes).and_then(|id| rules.get(&id));
            found = rule == Some(&Rule::Locked);
        }
        if found {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}
