//! Which object a file belongs to and what the support says about it.
//!
//! In the directories of a dump the place of a file names its objects: `Catalogs/X/Forms/F/...`
//! belongs to the form `F` and then to the catalog `X`; the nearest one with a rule decides. The
//! uuid of an object is in its own file, that of a command only in the file of the object it
//! belongs to, whatever lies beside its directory. An object whose uuid cannot be found out may be
//! a locked one: [`ObjectSupport::Undescribed`].

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::super::DumpFormat;
use super::parse::{Rule, Support};
use super::parts::{Child, Parts, child, described, locked_parts};
use super::places::{
    configuration_file, description, in_metadata, is_configuration, is_embedded, is_in_collection,
    is_named, is_of_configuration, is_of_object, is_of_parts, object_dirs,
};
use super::{Dump, ObjectId, ObjectSupport, occupied, whole};
use crate::names::key;

/// Kept next to a configuration, these are no part of it.
const EXTERNAL: [&str; 2] = ["ExternalDataProcessor", "ExternalReport"];

/// An object a file belongs to.
pub(super) struct Owner {
    /// `None`: it is not known.
    uuid: Option<u128>,
    /// Its place in the dump without the extension.
    pub(super) place: PathBuf,
}

impl Owner {
    pub(super) fn id(&self) -> ObjectId {
        match self.uuid {
            Some(uuid) => ObjectId::Uuid(uuid),
            None => ObjectId::Named(match self.place.to_str() {
                Some(name) => key(name).into(),
                None => self.place.clone(),
            }),
        }
    }
}

/// The object that decides about an edit of `file` and its support; `None`: no object of the
/// configuration, or a new one. Reads files.
pub(super) fn state_of(
    file: &Path,
    dump: &Dump<'_>,
    support: &Support,
) -> Option<(Owner, ObjectSupport)> {
    let owners = owners(file, dump);
    if let Some(state) = whole(support) {
        // An object that is new or not known belongs to the configuration.
        let placed = !owners.is_empty() || describes_new(file, dump);
        let known = owners.into_iter().find(|owner| owner.uuid.is_some());
        let owner = known.or_else(|| placed.then(|| configuration(dump)))?;
        return Some((owner, state));
    }
    let Support::Rules(rules) = support else {
        return None;
    };
    let (owner, state) = decide(owners, rules)?;
    let state = with_parts(state, file, dump, rules);
    // The vendor's configuration always has a record: this is the description of another one.
    let foreign = state == ObjectSupport::Own && is_configuration(file, dump.root, dump.format);
    let state = if foreign {
        ObjectSupport::Undescribed
    } else {
        state
    };
    Some((owner, state))
}

/// `file` is the description of an object the configuration does not have. The directory is
/// written as the dump writes it: `reports/result.xml` is the project's own.
fn describes_new(file: &Path, dump: &Dump<'_>) -> bool {
    let dirs = object_dirs(file, dump.root, dump.format);
    let dir = dirs.first();
    dir.is_some_and(|dir| is_in_collection(dir) && description(dir, dump.format) == file)
}

/// `file` belongs to a new object whose description is written together with it: it is among `files`.
pub(super) fn is_of_new(
    file: &Path,
    files: &[PathBuf],
    dump: &Dump<'_>,
    support: &Support,
) -> bool {
    let dirs = object_dirs(file, dump.root, dump.format);
    let own = dirs.first().map(|dir| description(dir, dump.format));
    own.is_some_and(|own| {
        files.contains(&own) && !occupied(&own) && state_of(&own, dump, support).is_none()
    })
}

/// The nearest of `owners` with a rule, or one that may have it.
fn decide(owners: Vec<Owner>, rules: &HashMap<u128, Rule>) -> Option<(Owner, ObjectSupport)> {
    let own = |owner: &Owner| owner.uuid.is_some_and(|id| !rules.contains_key(&id));
    let ruled = owners.iter().enumerate().find_map(|(at, owner)| {
        let state = match owner.uuid {
            // What is in an object that is not the vendor's is not the vendor's either.
            None if owners.iter().skip(at + 1).any(own) => return None,
            None => ObjectSupport::Undescribed,
            Some(id) => match rules.get(&id)? {
                Rule::Locked => ObjectSupport::Locked,
                Rule::Editable => ObjectSupport::Editable,
                Rule::Removed => ObjectSupport::Removed,
            },
        };
        Some((at, state))
    });
    let (at, state) = ruled.unwrap_or((0, ObjectSupport::Own));
    let owner = owners.into_iter().nth(at)?;
    Some((owner, state))
}

/// `state` of the object `file` belongs to, unless `file` describes the object and something locked
/// in it, or may do so: which of its parts an edit touches is not known.
fn with_parts(
    state: ObjectSupport,
    file: &Path,
    dump: &Dump<'_>,
    rules: &HashMap<u128, Rule>,
) -> ObjectSupport {
    if state.guarded() || !describes_parts(file, dump) {
        return state;
    }
    // In an EDT project the file of the configuration has the languages, which a dump of the
    // Configurator keeps apart, and gets every new object: their rules are left out.
    let none = HashMap::new();
    let rules = if is_of_configuration(file, dump.root, dump.format) {
        &none
    } else {
        rules
    };
    match locked_parts(file, rules) {
        Parts::Locked => ObjectSupport::PartsLocked,
        // The parts of an object that is not the vendor's are not his.
        Parts::Unread if state != ObjectSupport::Own => ObjectSupport::Undescribed,
        Parts::Unread | Parts::Free => state,
    }
}

fn describes_parts(file: &Path, dump: &Dump<'_>) -> bool {
    match dump.format {
        DumpFormat::Configurator => described(file, dump.format).is_some(),
        DumpFormat::Edt => is_named(file.extension(), "mdo"),
    }
}

/// The objects `file` belongs to, the nearest first.
fn owners(file: &Path, dump: &Dump<'_>) -> Vec<Owner> {
    if is_configuration(file, dump.root, dump.format) {
        return vec![configuration(dump)];
    }
    let dirs = object_dirs(file, dump.root, dump.format);
    let is_object = |dir: &PathBuf| {
        let found = described(&description(dir, dump.format), dump.format);
        found.is_some_and(|found| !is_external(&found.class))
    };
    // A kind of objects unknown here is recognised by the description.
    if in_metadata(file, dump.root, dump.format) || dirs.first().is_some_and(is_object) {
        return by_place(file, &dirs, dump);
    }
    elsewhere(file, dump)
}

/// The objects with the directories `dirs`, the outermost first there.
fn by_place(file: &Path, dirs: &[PathBuf], dump: &Dump<'_>) -> Vec<Owner> {
    let mut owners = Vec::new();
    let mut above = configuration_file(dump.root, dump.format);
    let placed = is_of_object(file, dump.root, dump.format);
    for dir in dirs {
        let own = description(dir, dump.format);
        let embedded = is_embedded(dir, dump.format);
        let found = if embedded {
            child(&above, dir, dump.format)
        } else {
            by_own_file(&own, &above, dir, dump)
        };
        let uuid = match found {
            Child::Found(uuid) => uuid,
            // Only its directory is called like one of objects.
            _ if owners.is_empty() && !placed => break,
            Child::Unread => None,
            Child::Missing if may_be_lost(dir, embedded, dirs, dump) => None,
            // The configuration does not name it. A description written now makes a new object of
            // it; other files of an object nothing describes are not understood.
            Child::Missing if owners.is_empty() && own != file => None,
            Child::Missing => break,
        };
        let place = dir.strip_prefix(dump.root).unwrap_or(dir).to_owned();
        owners.push(Owner { uuid, place });
        if embedded {
            // Its directory has no more objects.
            break;
        }
        above = own;
    }
    owners.reverse();
    owners
}

/// The object with the directory `dir`, one of `dirs`, which no description has, is not new if
/// something of it is there. It may have lost its description, and its name may have been taken out
/// of the file above by an edit that was free: the support state knows no names.
fn may_be_lost(dir: &Path, embedded: bool, dirs: &[PathBuf], dump: &Dump<'_>) -> bool {
    let Some(outermost) = dirs.first() else {
        return false;
    };
    if dir != outermost && !is_of_parts(dir) {
        return false;
    }
    let has_files = match fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_some(),
        Err(_) => occupied(dir),
    };
    // A description that is there tells nothing. The directory is written as the dump writes it:
    // `reports/result.xml` is the project's own.
    let described = !embedded && is_in_collection(outermost);
    has_files || (described && occupied(&description(dir, dump.format)))
}

/// The object with the description `own`. One that describes another object, by its name or kind,
/// tells nothing about this one. If it describes none, the description `above` says whether there
/// is such an object.
fn by_own_file(own: &Path, above: &Path, dir: &Path, dump: &Dump<'_>) -> Child {
    let Some(found) = described(own, dump.format) else {
        return child(above, dir, dump.format);
    };
    if found.belongs_to(dir) {
        return Child::Found(found.uuid);
    }
    Child::Unread
}

/// The objects described above a file that is not where the dump keeps its objects; none for an
/// external data processor or report.
fn elsewhere(file: &Path, dump: &Dump<'_>) -> Vec<Owner> {
    let above = file.ancestors().skip(1);
    let above = above.take_while(|dir| *dir != dump.root);
    let above = above.map(|dir| description(dir, dump.format));
    let mut owners = Vec::new();
    for path in std::iter::once(file.to_owned()).chain(above) {
        let Some(found) = described(&path, dump.format) else {
            continue;
        };
        if is_external(&found.class) {
            return Vec::new();
        }
        if found.uuid.is_some() {
            let place = path.strip_prefix(dump.root).unwrap_or(&path);
            owners.push(Owner {
                uuid: found.uuid,
                place: place.with_extension(""),
            });
        }
    }
    owners
}

fn is_external(class: &str) -> bool {
    EXTERNAL.contains(&class)
}

fn configuration(dump: &Dump<'_>) -> Owner {
    Owner {
        uuid: dump.configuration,
        place: PathBuf::from("Configuration"),
    }
}
