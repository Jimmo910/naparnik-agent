//! Vendor support of a configuration in a Configurator dump or a 1C:EDT project: which objects are
//! locked, and the guard of a session that has edits of them confirmed.
//!
//! The dump of a file is found from the file up (the nearest `Configuration.xml` of a
//! configuration), so copies of the project and added directories need nothing special. Where a
//! dump on support keeps its objects there is no other dump: a `Configuration.xml` written there,
//! by whatever means, does not take them out of it. How the object of a file is found is in
//! `owners.rs`, what its description says in `parts.rs`, what is different in the sources of an EDT
//! project in `edt.rs`.
//!
//! An edit passes without a question only if it is known that it may: a support file or a
//! description that is there but cannot be read, or contradicts itself, does not switch the guard
//! off.

mod distr;
mod edt;
mod owners;
mod parse;
mod parts;
mod places;
pub(crate) mod text;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use super::{DumpFormat, OnecRoot, RootKind, display_path, label};
use crate::config::SupportMode;
use crate::model_text;
use owners::{is_of_new, state_of};
use parse::{Rule, Support};
pub use places::METADATA_DIRS;
use places::{
    EXT, configuration_file, full_name, in_metadata, is_named, is_of_configuration, own_dir,
    relative,
};

const SUPPORT_FILE: &str = "ParentConfigurations.bin";
/// A support file counts as a locked object of its own: an edit of it could unlock all others.
const SUPPORT_FILES: [&str; 2] = [SUPPORT_FILE, edt::DISTR];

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
    /// The support file is read, but not what describes the object: it is missing, damaged or too
    /// long.
    Undescribed,
}

impl ObjectSupport {
    /// An edit is asked about.
    fn guarded(self) -> bool {
        matches!(
            self,
            Self::Locked | Self::Closed | Self::PartsLocked | Self::Unknown | Self::Undescribed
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
            Self::Undescribed => model_text::SUPPORT_UNDESCRIBED,
        }
    }
}

/// An object an edit may not change without a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedObject {
    /// Its dump as seen from the project, and what it is there.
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
            ObjectSupport::Unknown | ObjectSupport::Undescribed | ObjectSupport::PartsLocked
        )
    })
}

/// The same for a copy of the project; another dump with the same objects has other keys.
type ObjectKey = (PathBuf, ObjectId);

/// How a "yes" about an object is remembered.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ObjectId {
    Uuid(u128),
    /// By its place in the dump: a support file, or an object whose uuid is not known.
    Named(String),
}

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
}

/// The size and the time of a support file.
type Stamp = (u64, Option<SystemTime>);

/// The dump a file is in.
struct Dump<'a> {
    /// The directory with `Catalogs` and the others.
    root: &'a Path,
    format: DumpFormat,
    /// The uuid of the configuration, if its description can be read.
    configuration: Option<u128>,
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
            let Some(object) = guarded_object(file, &dump, &place, &support) else {
                continue;
            };
            if object.state == ObjectSupport::Undescribed && is_of_new(file, files, &dump, &support)
            {
                continue;
            }
            let known = out.locked.iter().any(|other| other.key == object.key);
            if !known && !self.memory().agreed.contains(&object.key) {
                out.locked.push(object);
            }
        }
        out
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

    /// The support of the object described by or owning `file`; `None`: its configuration is not on
    /// support, or it is no object of a dump. Reads files.
    pub fn object(&self, file: &Path) -> Option<ObjectSupport> {
        let dump = self.dump_of(file)?;
        let support = self.support(dump.root, dump.format);
        match *support {
            Support::Absent => None,
            Support::Unknown => Some(ObjectSupport::Unknown),
            Support::Closed | Support::Rules(_) => {
                state_of(file, &dump, &support).map(|(_, state)| state)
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
            Err(e) if e.kind() == ErrorKind::NotFound && !occupied(&path) => {
                return Arc::new(Support::Absent);
            }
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

/// Something is at `path`, readable or not: also a directory, or a link that leads nowhere, there
/// or in place of the directory above.
fn occupied(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => true,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            let above = path.parent();
            above.is_some_and(|dir| dir.is_symlink() && !dir.exists())
        }
        Err(e) => e.kind() != ErrorKind::NotADirectory,
    }
}

fn dumps_at(root: &Path) -> impl Iterator<Item = Dump<'_>> {
    let formats = [DumpFormat::Configurator, DumpFormat::Edt];
    formats
        .into_iter()
        .filter_map(move |format| dump_at(root, format))
}

/// The dump with its root at `root`. A module may be called `Configuration` too, so the content of
/// the file decides; a broken or missing one does not take the support away.
fn dump_at(root: &Path, format: DumpFormat) -> Option<Dump<'_>> {
    let found = parts::described(&configuration_file(root, format), format);
    let found = found.filter(|found| found.class == "Configuration");
    if found.is_none() && !occupied(&support_file(root, format)) {
        return None;
    }
    Some(Dump {
        root,
        format,
        configuration: found.and_then(|found| found.uuid),
    })
}

/// What `/status all` calls one of several dumps.
fn title(root: &OnecRoot) -> String {
    if root.path.as_os_str().is_empty() && !root.name.is_empty() {
        return label(&root.name, usize::MAX);
    }
    display_path(&root.path)
}

/// The name of `file` if it is a support file of `dump`, also one not written yet.
fn known_support_file(file: &Path, dump: &Dump<'_>) -> Option<&'static str> {
    let own = is_of_configuration(file, dump.root, dump.format)
        && file.parent().and_then(Path::parent) == Some(dump.root);
    if !own {
        return None;
    }
    let mut known = SUPPORT_FILES.into_iter();
    known.find(|name| is_named(file.file_name(), name))
}

/// The object of `dump` an edit of `file` is asked about. `place`: the dump as seen from the
/// project.
fn guarded_object(
    file: &Path,
    dump: &Dump<'_>,
    place: &Path,
    support: &Support,
) -> Option<LockedObject> {
    let (id, name, state) = if let Some(name) = known_support_file(file, dump) {
        let id = ObjectId::Named(name.to_owned());
        let state = whole(support).unwrap_or(ObjectSupport::Locked);
        (id, format!("{}/{name}", own_dir(dump.format)), state)
    } else {
        let (owner, state) = state_of(file, dump, support)?;
        (owner.id(), owner.name, state)
    };
    state.guarded().then(|| LockedObject {
        key: (place.to_owned(), id),
        name: full_name(place, &name),
        state,
    })
}

/// The support of every object, if it is the same for all of them.
fn whole(support: &Support) -> Option<ObjectSupport> {
    match support {
        Support::Closed => Some(ObjectSupport::Closed),
        Support::Unknown => Some(ObjectSupport::Unknown),
        Support::Absent | Support::Rules(_) => None,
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
