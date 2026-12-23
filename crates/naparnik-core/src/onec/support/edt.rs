//! The files of a 1C:EDT project. Its dump is the directory with the sources, `src`: an object is
//! described by `Catalogs/X/X.mdo`, its forms, templates and commands (`Catalogs/X/Forms/F`)
//! inside the same file, the configuration by `Configuration/Configuration.mdo`.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use super::super::xml::{XmlNode, scan};
use super::super::{DumpFormat, display_path};
use super::parse::uuid;
use super::places::own_dir;
use super::{Described, Dump, HEAD_BYTES, SUPPORT_FILE, head};

/// The support in the versions of EDT that do not write [`SUPPORT_FILE`].
pub(super) const DISTR: &str = "Configuration.distr";
/// A longer description is not searched for forms.
const MAX_BYTES: u64 = 16 * 1024 * 1024;

/// The support file of the project with its sources at `root`.
pub(super) fn support_file(root: &Path) -> PathBuf {
    let dir = root.join(own_dir(DumpFormat::Edt));
    let distr = dir.join(DISTR);
    // One that cannot be looked at is not taken for a missing one.
    if distr.try_exists().unwrap_or(true) {
        distr
    } else {
        dir.join(SUPPORT_FILE)
    }
}

/// The sources at `root`. As for a dump of the Configurator, a broken description does not take
/// the support away.
pub(super) fn dump_at(root: &Path) -> Option<Dump<'_>> {
    let found = described(&root.join(own_dir(DumpFormat::Edt)));
    let found = found.filter(|(class, _)| class == "Configuration");
    if found.is_none() && !support_file(root).is_file() {
        return None;
    }
    Some(Dump {
        root,
        format: DumpFormat::Edt,
        configuration: found.and_then(|(_, id)| id),
    })
}

/// The objects `file` is in the directories of, the nearest first.
pub(super) fn objects(file: &Path, root: &Path) -> Vec<Described> {
    let above = file.ancestors().skip(1);
    let inside = above.take_while(|dir| *dir != root);
    inside
        .filter_map(|dir| {
            let (class, id) = described(dir).or_else(|| part(dir))?;
            let name = display_path(dir.strip_prefix(root).ok()?);
            Some(Described { class, id, name })
        })
        .collect()
}

/// `X/X.mdo` in the directory `X` of an object. A change of it asks only by the lock of `X`: what
/// else is described there (attributes, tabular sections, forms) has a lock of its own, which is
/// not looked at, as it is not known what the change touches.
fn description(dir: &Path) -> Option<PathBuf> {
    let mut name = dir.file_name()?.to_owned();
    name.push(".mdo");
    Some(dir.join(name))
}

/// The class and the uuid of the object with the directory `dir`.
fn described(dir: &Path) -> Option<(String, Option<u128>)> {
    let bytes = head(&description(dir)?, HEAD_BYTES)?;
    let source = String::from_utf8_lossy(&bytes);
    let mut found = None;
    // A head cut inside the file ends in an error: what was read is used.
    let _ = scan(&source, |node| {
        if let XmlNode::Start {
            path: [class],
            attributes,
        } = node
        {
            found = Some((class.clone(), id_of(attributes)));
        }
        ControlFlow::Break(())
    });
    found
}

/// The same for a form, a template or a command with the directory `X/Forms/F`: the element
/// `forms` with this name in the description of `X`.
fn part(dir: &Path) -> Option<(String, Option<u128>)> {
    let name = dir.file_name()?.to_str()?.to_lowercase();
    let collection = dir.parent()?;
    let kind = collection.file_name()?.to_str()?;
    let bytes = head(&description(collection.parent()?)?, MAX_BYTES)?;
    let source = String::from_utf8_lossy(&bytes);
    let mut id = None;
    let mut found = None;
    let _ = scan(&source, |node| {
        match node {
            XmlNode::Start {
                path: [_, element],
                attributes,
            } if element.eq_ignore_ascii_case(kind) => id = id_of(attributes),
            XmlNode::End {
                path: [_, element, field],
                text,
            } if field == "name"
                && element.eq_ignore_ascii_case(kind)
                && text.trim().to_lowercase() == name =>
            {
                found = Some((element.clone(), id));
                return ControlFlow::Break(());
            }
            _ => {}
        }
        ControlFlow::Continue(())
    });
    found
}

fn id_of(attributes: &[(String, String)]) -> Option<u128> {
    let id = attributes.iter().find(|(name, _)| name == "uuid");
    id.and_then(|(_, id)| uuid(id))
}
