//! Vendor support of a configuration in a Configurator dump or a 1C:EDT project: which objects are
//! locked, and the guard of a session that has edits of them confirmed.
//!
//! The dump of a file is found from the file up (the nearest `Configuration.xml` of a
//! configuration), so copies of the project and added directories need nothing special. Where a
//! dump on support keeps its objects there is no other dump: a `Configuration.xml` written there,
//! by whatever means, does not take them out of it. The
//! object is found the same way: `Catalogs/X/Forms/F/Ext/Form/Module.bsl` belongs to
//! `Catalogs/X/Forms/F.xml`, then to `Catalogs/X.xml`; the nearest one with a rule decides.
//! A command has no file of its own: `Catalogs/X/Commands/C` is described in `Catalogs/X.xml`, like
//! the attributes and the tabular sections (`parts.rs`).
//! What is different in the sources of an EDT project is in `edt.rs`.
//!
//! A support file that is there but cannot be read does not switch the guard off: nobody knows what
//! is locked, so an edit of any object is asked about.

mod distr;
mod edt;
mod parse;
mod parts;
mod places;
pub(crate) mod text;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use super::xml::{XmlNode, scan};
use super::{CONFIGURATION_XML, DumpFormat, OnecRoot, RootKind, display_path, label};
use crate::config::SupportMode;
use crate::model_text;
use parse::{Rule, Support};
pub use places::METADATA_DIRS;
use places::{EXT, full_name, in_metadata, is_named, is_of_configuration, own_dir, relative};

const SUPPORT_FILE: &str = "ParentConfigurations.bin";
/// A support file counts as a locked object of its own: an edit of it could unlock all others.
const SUPPORT_FILE_IDS: [(&str, u128); 2] = [(SUPPORT_FILE, 0), (edt::DISTR, 1)];
/// A closed configuration whose own uuid is not known.
const CONFIGURATION_ID: u128 = u128::MAX;
/// Kept next to a configuration, these are no part of it.
const EXTERNAL: [&str; 2] = ["ExternalDataProcessor", "ExternalReport"];
/// The uuid of an object is at the start of its file.
const HEAD_BYTES: u64 = 64 * 1024;

/// The support of one object of a configuration on support.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectSupport {
    Locked,
    /// The whole configuration may not be changed.
    Closed,
    /// The object may be changed, but its file also describes something locked.
    PartsLocked,
    Editable,
    Removed,
    /// Not an object of the vendor.
    Own,
    /// The support file cannot be read.
    Unknown,
}

impl ObjectSupport {
    /// An edit is asked about.
    fn guarded(self) -> bool {
        matches!(
            self,
            Self::Locked | Self::Closed | Self::PartsLocked | Self::Unknown
        )
    }

    pub fn describe_for_model(self) -> &'static str {
        match self {
            Self::Locked => model_text::SUPPORT_LOCKED,
            Self::Closed => model_text::SUPPORT_CLOSED,
            Self::PartsLocked => model_text::SUPPORT_PARTS_LOCKED,
            Self::Editable => model_text::SUPPORT_EDITABLE,
            Self::Removed => model_text::SUPPORT_REMOVED,
            Self::Own => model_text::SUPPORT_OWN,
            Self::Unknown => model_text::SUPPORT_UNKNOWN,
        }
    }
}

/// An object an edit may not change without a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedObject {
    /// Its dump as seen from the project, and its uuid.
    key: ObjectKey,
    /// Its place in the project without the extension: `Catalogs/X`, `src/cf/Catalogs/X`.
    pub name: String,
    /// Why it is asked about: never one that may simply be changed.
    pub state: ObjectSupport,
}

/// The names of `objects` by their state.
pub(crate) fn by_state(objects: &[LockedObject]) -> Vec<(ObjectSupport, Vec<&str>)> {
    let mut groups: Vec<(ObjectSupport, Vec<&str>)> = Vec::new();
    for object in objects {
        match groups.iter_mut().find(|(state, _)| *state == object.state) {
            Some((_, names)) => names.push(object.name.as_str()),
            None => groups.push((object.state, vec![object.name.as_str()])),
        }
    }
    groups
}

/// About some of `objects` it is not known whether the edit touches anything locked.
pub(crate) fn unsure(objects: &[LockedObject]) -> bool {
    objects.iter().any(|object| {
        matches!(
            object.state,
            ObjectSupport::Unknown | ObjectSupport::PartsLocked
        )
    })
}

/// The same for a copy of the project; another dump with the same objects has other keys.
type ObjectKey = (PathBuf, u128);

/// What [`SupportLock::check`] found.
#[derive(Debug, Default)]
pub(crate) struct Checked {
    pub(crate) locked: Vec<LockedObject>,
    /// For the user.
    pub(crate) warnings: Vec<String>,
}

/// The guard of a session, shared with its agents.
#[derive(Debug, Default)]
pub struct SupportLock {
    mode: SupportMode,
    memory: Mutex<Memory>,
}

#[derive(Debug, Default)]
struct Memory {
    /// By the support file.
    files: HashMap<PathBuf, (Stamp, Arc<Support>)>,
    /// The objects the user let change.
    agreed: HashSet<ObjectKey>,
    warned: bool,
    noted: bool,
}

/// The size and the time of a support file.
type Stamp = (u64, Option<SystemTime>);

/// The dump a file is in.
struct Dump<'a> {
    /// The directory with `Catalogs` and the others.
    root: &'a Path,
    format: DumpFormat,
    configuration: Option<u128>,
}

/// An object found by the file that describes it.
struct Described {
    class: String,
    id: Option<u128>,
    name: String,
}

/// The object a file belongs to.
struct Owner {
    id: u128,
    name: String,
}

impl SupportLock {
    pub fn new(mode: SupportMode) -> Self {
        Self {
            mode,
            memory: Mutex::default(),
        }
    }

    pub(crate) fn mode(&self) -> SupportMode {
        self.mode
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The locked objects `files` of `project` (resolved paths) belong to, without those the user
    /// agreed to. Reads files.
    pub(crate) fn check(&self, project: &Path, files: &[PathBuf]) -> Checked {
        let mut out = Checked::default();
        if self.mode == SupportMode::Off {
            return out;
        }
        for file in files {
            let Some(dump) = self.dump_of(file) else {
                continue;
            };
            let support = self.support(dump.root, dump.format);
            if *support == Support::Absent {
                continue;
            }
            if *support == Support::Unknown {
                out.warnings.extend(self.warn_once(&dump));
            }
            let place = relative(dump.root, project);
            self.look(file, &dump, &place, &support, &mut out);
        }
        out
    }

    /// `place`: the dump as seen from the project.
    fn look(
        &self,
        file: &Path,
        dump: &Dump<'_>,
        place: &Path,
        support: &Support,
        out: &mut Checked,
    ) {
        let object = if let Some((name, id)) = known_support_file(file, dump) {
            LockedObject {
                key: (place.to_owned(), id),
                name: full_name(place, &format!("{}/{name}", own_dir(dump.format))),
                state: whole(support).unwrap_or(ObjectSupport::Locked),
            }
        } else {
            let owners = owners(file, dump, support);
            let Some((owner, state)) = decide(&owners, support) else {
                if of_an_object(file, dump) {
                    out.warnings.extend(self.note_once(file));
                }
                return;
            };
            let state = with_parts(state, file, dump, support);
            if !state.guarded() {
                return;
            }
            LockedObject {
                key: (place.to_owned(), owner.id),
                name: full_name(place, &owner.name),
                state,
            }
        };
        let known = out.locked.iter().any(|other| other.key == object.key);
        if !known && !self.memory().agreed.contains(&object.key) {
            out.locked.push(object);
        }
    }

    /// The user let these objects change: no more questions about them in this session.
    pub(crate) fn agree(&self, objects: &[LockedObject]) {
        let keys = objects.iter().map(|object| object.key.clone());
        self.memory().agreed.extend(keys);
    }

    fn warn_once(&self, dump: &Dump<'_>) -> Option<String> {
        let first = !std::mem::replace(&mut self.memory().warned, true);
        first.then(|| text::support_unknown(&support_file(dump.root, dump.format)))
    }

    fn note_once(&self, file: &Path) -> Option<String> {
        let first = !std::mem::replace(&mut self.memory().noted, true);
        first.then(|| text::support_no_owner(file))
    }

    /// The support of the object described by or owning `file`; `None`: its configuration is not on
    /// support, or it is no object of a dump. Reads files.
    pub fn object(&self, file: &Path) -> Option<ObjectSupport> {
        let dump = self.dump_of(file)?;
        let support = self.support(dump.root, dump.format);
        match *support {
            Support::Absent => None,
            Support::Unknown => Some(ObjectSupport::Unknown),
            Support::Closed | Support::Rules(_) => {
                let owners = owners(file, &dump, &support);
                let (_, state) = decide(&owners, &support)?;
                Some(with_parts(state, file, &dump, &support))
            }
        }
    }

    /// A line for `/status all` for each dump of a configuration among `roots` of `project`, with
    /// its place if there are several. Reads files.
    pub fn status(&self, project: &Path, roots: &[OnecRoot]) -> Vec<String> {
        let dumps = roots
            .iter()
            .filter(|root| root.kind == RootKind::Configuration);
        let dumps: Vec<&OnecRoot> = dumps.collect();
        dumps
            .iter()
            .map(|root| {
                let support = self.support(&project.join(root.source_dir()), root.format);
                let mut line = describe(&support);
                if self.mode == SupportMode::Off && *support != Support::Absent {
                    line.push_str(text::SUPPORT_NOT_CHECKED);
                }
                if dumps.len() > 1 {
                    line = format!("{}: {line}", title(root));
                }
                line
            })
            .collect()
    }

    /// The dump `file` is in: the nearest one, unless that is among the objects of a dump on support.
    fn dump_of<'a>(&self, file: &'a Path) -> Option<Dump<'a>> {
        let mut dumps = file.ancestors().skip(1).flat_map(dumps_at);
        let nearest = dumps.next()?;
        Some(dumps.fold(nearest, |inner, outer| {
            if self.covers(&outer, &inner) {
                outer
            } else {
                inner
            }
        }))
    }

    /// `outer` is on support, and `inner` is among its objects or the same directory taken for a
    /// dump of the other format without support.
    fn covers(&self, outer: &Dump<'_>, inner: &Dump<'_>) -> bool {
        let absent = |dump: &Dump<'_>| *self.support(dump.root, dump.format) == Support::Absent;
        let within = if inner.root == outer.root {
            absent(inner)
        } else {
            in_metadata(inner.root, outer.root, outer.format)
        };
        within && !absent(outer)
    }

    /// The support of the dump at `root`, read again only when the size or the time of its file
    /// changed.
    fn support(&self, root: &Path, format: DumpFormat) -> Arc<Support> {
        let path = support_file(root, format);
        let stamp = match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => (meta.len(), meta.modified().ok()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Arc::new(Support::Absent),
            _ => return Arc::new(Support::Unknown),
        };
        let mut memory = self.memory();
        if let Some((known, support)) = memory.files.get(&path)
            && *known == stamp
        {
            return Arc::clone(support);
        }
        let support = Arc::new(read(&path));
        let entry = (stamp, Arc::clone(&support));
        memory.files.insert(path, entry);
        support
    }
}

/// Where the dump at `root` keeps its support.
fn support_file(root: &Path, format: DumpFormat) -> PathBuf {
    match format {
        DumpFormat::Configurator => root.join(EXT).join(SUPPORT_FILE),
        DumpFormat::Edt => edt::support_file(root),
    }
}

fn read(path: &Path) -> Support {
    let text = head(path, parse::MAX_BYTES + 1)
        .filter(|bytes| bytes.len() as u64 <= parse::MAX_BYTES)
        .and_then(|bytes| String::from_utf8(bytes).ok());
    match text {
        None => Support::Unknown,
        Some(text) if path.ends_with(edt::DISTR) => distr::parse(&text),
        Some(text) => parse::parse(&text),
    }
}

/// At most `limit` bytes of the start of a regular file.
fn head(path: &Path, limit: u64) -> Option<Vec<u8>> {
    if !path.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    let file = fs::File::open(path).ok()?;
    file.take(limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The class and the uuid of the object a Configurator file describes.
fn described(path: &Path) -> Option<(String, Option<u128>)> {
    let bytes = head(path, HEAD_BYTES)?;
    let source = String::from_utf8_lossy(&bytes);
    let mut found = None;
    // A head cut inside the file ends in an error: what was read is used.
    let _ = scan(&source, |node| {
        let XmlNode::Start { path, attributes } = node else {
            return ControlFlow::Break(());
        };
        match path {
            [root] if root == "MetaDataObject" => return ControlFlow::Continue(()),
            [_, class] => found = Some((class.clone(), parts::id_of(attributes))),
            _ => {}
        }
        ControlFlow::Break(())
    });
    found
}

fn dumps_at(root: &Path) -> impl Iterator<Item = Dump<'_>> {
    [dump_at(root), edt::dump_at(root)].into_iter().flatten()
}

/// The dump of the Configurator with its root at `root`. A module may be called `Configuration`
/// too, so the content of the file decides; a broken or missing one does not take the support away.
fn dump_at(root: &Path) -> Option<Dump<'_>> {
    let found = described(&root.join(CONFIGURATION_XML));
    let found = found.filter(|(class, _)| class == "Configuration");
    if found.is_none() && !root.join(EXT).join(SUPPORT_FILE).is_file() {
        return None;
    }
    Some(Dump {
        root,
        format: DumpFormat::Configurator,
        configuration: found.and_then(|(_, id)| id),
    })
}

/// What `/status all` calls one of several dumps.
fn title(root: &OnecRoot) -> String {
    if root.path.as_os_str().is_empty() && !root.name.is_empty() {
        return label(&root.name, usize::MAX);
    }
    display_path(&root.path)
}

/// The name and the key of `file` if it is a support file of `dump`, also one not written yet.
fn known_support_file(file: &Path, dump: &Dump<'_>) -> Option<(&'static str, u128)> {
    let own = is_of_configuration(file, dump.root, dump.format)
        && file.parent().and_then(Path::parent) == Some(dump.root);
    if !own {
        return None;
    }
    let mut known = SUPPORT_FILE_IDS.into_iter();
    known.find(|(name, _)| is_named(file.file_name(), name))
}

/// `file` looks like a part of a metadata object: `Catalogs/X/Ext/...`, or it describes one. In an
/// EDT project that is everything in `Catalogs/X` but the description, which may be a new one.
fn of_an_object(file: &Path, dump: &Dump<'_>) -> bool {
    if !in_metadata(file, dump.root, dump.format) {
        return false;
    }
    let inside = file.strip_prefix(dump.root).unwrap_or(file);
    match dump.format {
        DumpFormat::Configurator => {
            inside.iter().any(|part| is_named(Some(part), EXT)) || described(file).is_some()
        }
        DumpFormat::Edt => inside.iter().count() > 2 && !is_named(file.extension(), "mdo"),
    }
}

/// The support of every object, if it is the same for all of them.
fn whole(support: &Support) -> Option<ObjectSupport> {
    match support {
        Support::Closed => Some(ObjectSupport::Closed),
        Support::Unknown => Some(ObjectSupport::Unknown),
        Support::Absent | Support::Rules(_) => None,
    }
}

/// The objects `file` belongs to, the nearest first. A new object of a configuration that is closed
/// or has an unreadable support file belongs to the configuration.
fn owners(file: &Path, dump: &Dump<'_>, support: &Support) -> Vec<Owner> {
    let mut owners = described_owners(file, dump);
    let metadata = in_metadata(file, dump.root, dump.format);
    if owners.is_empty() && whole(support).is_some() && metadata {
        let id = dump.configuration.unwrap_or(CONFIGURATION_ID);
        owners.push(configuration(id));
    }
    owners
}

/// The owners of `file` found by the files that describe them.
fn described_owners(file: &Path, dump: &Dump<'_>) -> Vec<Owner> {
    if is_of_configuration(file, dump.root, dump.format) {
        return dump.configuration.into_iter().map(configuration).collect();
    }
    let found = match dump.format {
        DumpFormat::Configurator => objects(file, dump.root),
        DumpFormat::Edt => edt::objects(file, dump.root),
    };
    let external = found
        .iter()
        .any(|object| EXTERNAL.contains(&object.class.as_str()));
    if external && !in_metadata(file, dump.root, dump.format) {
        return Vec::new();
    }
    found
        .into_iter()
        .filter_map(|object| {
            Some(Owner {
                id: object.id?,
                name: object.name,
            })
        })
        .collect()
}

/// The object `file` of a Configurator dump describes and those it is in the directories of, the
/// nearest first.
fn objects(file: &Path, root: &Path) -> Vec<Described> {
    let above = file.ancestors().skip(1);
    let inside = above.take_while(|dir| *dir != root);
    let inside = inside.map(|dir| {
        let path = parts::beside(dir);
        let found = described(&path).or_else(|| parts::command(dir));
        (path, found)
    });
    std::iter::once((file.to_owned(), described(file)))
        .chain(inside)
        .filter_map(|(path, found)| {
            let (class, id) = found?;
            let name = path.strip_prefix(root).ok()?.with_extension("");
            let name = display_path(&name);
            Some(Described { class, id, name })
        })
        .collect()
}

fn configuration(id: u128) -> Owner {
    Owner {
        id,
        name: "Configuration".to_owned(),
    }
}

/// The object that decides about an edit and its support; `None` without an owner.
fn decide<'a>(owners: &'a [Owner], support: &Support) -> Option<(&'a Owner, ObjectSupport)> {
    let nearest = owners.first()?;
    if let Some(state) = whole(support) {
        return Some((nearest, state));
    }
    let Support::Rules(rules) = support else {
        return None;
    };
    let ruled = owners.iter().find_map(|owner| {
        let state = match rules.get(&owner.id)? {
            Rule::Locked => ObjectSupport::Locked,
            Rule::Editable => ObjectSupport::Editable,
            Rule::Removed => ObjectSupport::Removed,
        };
        Some((owner, state))
    });
    Some(ruled.unwrap_or((nearest, ObjectSupport::Own)))
}

/// `state` of the object `file` belongs to, or [`ObjectSupport::PartsLocked`] if `file` describes
/// the object and something locked in it: which of them an edit touches is not known.
fn with_parts(
    state: ObjectSupport,
    file: &Path,
    dump: &Dump<'_>,
    support: &Support,
) -> ObjectSupport {
    let Support::Rules(rules) = support else {
        return state;
    };
    if !state.guarded() && describes_parts(file, dump) && parts::any_locked(file, rules) {
        return ObjectSupport::PartsLocked;
    }
    state
}

/// `file` describes an object. The configuration itself is left out: in an EDT project its file
/// has the languages, which a dump of the Configurator keeps apart, and gets every new object.
fn describes_parts(file: &Path, dump: &Dump<'_>) -> bool {
    if is_of_configuration(file, dump.root, dump.format) {
        return false;
    }
    match dump.format {
        DumpFormat::Configurator => described(file).is_some(),
        DumpFormat::Edt => is_named(file.extension(), "mdo"),
    }
}

fn describe(support: &Support) -> String {
    match support {
        Support::Absent => text::SUPPORT_ABSENT.to_owned(),
        Support::Closed => text::SUPPORT_CLOSED.to_owned(),
        Support::Unknown => text::SUPPORT_UNREADABLE.to_owned(),
        Support::Rules(rules) => {
            let count = |rule| rules.values().filter(|known| **known == rule).count();
            text::support_rules(
                count(Rule::Locked),
                count(Rule::Editable),
                count(Rule::Removed),
            )
        }
    }
}

#[cfg(test)]
mod tests;
