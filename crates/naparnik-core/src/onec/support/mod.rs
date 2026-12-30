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
mod inputs;
mod owners;
mod parse;
mod parts;
mod places;
mod shared;
pub(crate) mod text;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use super::{DumpFormat, OnecRoot, RootKind, display_path, label};
use crate::config::SupportMode;
use crate::model_text;
use owners::{Owner, is_of_new, state_of};
use parse::{Rule, Support};
pub(crate) use places::object_link;
use places::{EXT, configuration_file, full_name, in_metadata, is_named, own_dir, relative};
pub use places::{METADATA_DIRS, class_of};

const SUPPORT_FILE: &str = "ParentConfigurations.bin";
pub(crate) const LINK_STEPS: usize = 64;
/// A support file counts as a locked object of its own: an edit of it could unlock all others.
const SUPPORT_FILES: [&str; 2] = [SUPPORT_FILE, edt::DISTR];
const FORMATS: [DumpFormat; 2] = [DumpFormat::Configurator, DumpFormat::Edt];

/// The support of one object of a configuration on support. Of those an edit is asked about the
/// first is the strictest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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
    /// The support file is read, but not what describes the object: it is missing, damaged, too long
    /// or about another object.
    Undescribed,
    /// The support file itself.
    SupportFile,
}

impl ObjectSupport {
    /// An edit is asked about.
    fn guarded(self) -> bool {
        !matches!(self, Self::Editable | Self::Removed | Self::Own)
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
            Self::SupportFile => model_text::SUPPORT_FILE,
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
            ObjectSupport::Unknown
                | ObjectSupport::Undescribed
                | ObjectSupport::PartsLocked
                | ObjectSupport::SupportFile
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
    Named(PathBuf),
}

/// What [`SupportLock::check_in`] found.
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
    probed_roots: Mutex<HashMap<PathBuf, inputs::Roots>>,
}

#[derive(Debug, Default)]
struct Memory {
    #[cfg(test)]
    directory_reads: usize,
    #[cfg(test)]
    directory_limit: Option<usize>,
    /// The names stay with the session when the contents are read again.
    inputs: BTreeSet<PathBuf>,
    /// By the support file.
    files: HashMap<PathBuf, Cached>,
    /// The objects the user let change.
    agreed: HashSet<ObjectKey>,
    warned: bool,
    warned_of_two: bool,
}

#[derive(Debug)]
struct Cached {
    source: PathBuf,
    stamp: (u64, Option<SystemTime>),
    support: Arc<Support>,
    shared: Arc<shared::Cache>,
}

#[derive(Clone, Copy)]
enum Lookup {
    Edit,
    Metadata,
}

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
            probed_roots: Mutex::default(),
        }
    }

    pub(crate) fn mode(&self) -> SupportMode {
        self.mode
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    fn check(&self, project: &Path, files: &[PathBuf]) -> Checked {
        self.check_in(project, files, &[], &[], &[]).unwrap()
    }

    /// The locked objects along the paths in `files`, or the directory where ownership
    /// could not be determined. `unlisted` holds failed listings during path resolution.
    pub(crate) fn check_in(
        &self,
        project: &Path,
        files: &[PathBuf],
        roots: &[PathBuf],
        added: &[PathBuf],
        unlisted: &[PathBuf],
    ) -> Result<Checked, PathBuf> {
        let mut out = Checked::default();
        if self.mode == SupportMode::Off {
            return Ok(out);
        }
        let inputs = self.linked_inputs(project, files, roots, added, unlisted)?;
        // When two paths identify the same object, show its name in the dump.
        let remaining = files.iter().filter(|file| !inputs.contains(*file));
        for file in inputs.iter().chain(remaining) {
            let object = support_input(file, project)
                .inspect(|_| self.remember_input(file))
                .or_else(|| self.guarded_object(file, files, project, &mut out.warnings));
            let Some(object) = object else {
                continue;
            };
            let known = out.locked.iter().any(|other| other.key == object.key);
            if !known && !self.memory().agreed.contains(&object.key) {
                out.locked.push(object);
            }
        }
        Ok(out)
    }

    /// The object an edit of `file`, one of `files` that change together, is asked about.
    fn guarded_object(
        &self,
        file: &Path,
        files: &[PathBuf],
        project: &Path,
        warnings: &mut Vec<String>,
    ) -> Option<LockedObject> {
        let dumps = self.dumps_of(file, Lookup::Edit);
        warnings.extend(self.warn_once(&dumps, project));
        let mut found = states(file, &dumps);
        found.retain(|(_, state, dump, support)| {
            let new = *state == ObjectSupport::Undescribed && is_of_new(file, files, dump, support);
            state.guarded() && !new
        });
        let strictest = found.into_iter().min_by_key(|(_, state, ..)| *state);
        let (owner, state, dump, _) = strictest?;
        let place = relative(dump.root, project);
        Some(LockedObject {
            key: (place.clone(), owner.id()),
            name: full_name(&place, &display_path(&owner.place)),
            state,
        })
    }

    /// The user let these objects change: no more questions about them in this session.
    pub(crate) fn agree(&self, objects: &[LockedObject]) {
        let keys = objects.iter().map(|object| object.key.clone());
        self.memory().agreed.extend(keys);
    }

    /// A background patch finished. Keep the known paths and read their contents anew.
    pub fn refresh_after_patch(&self) {
        self.memory().files.clear();
    }

    /// `files` (resolved paths) have just been written. A support file among them is read again even
    /// if it has kept its size and time.
    pub(crate) fn written(&self, files: &[PathBuf]) {
        let mut memory = self.memory();
        if files.iter().any(|file| input_parts(file).is_some()) {
            memory.files.clear();
        } else {
            memory
                .files
                .retain(|_, entry| !files.contains(&entry.source));
        }
    }

    /// What is wrong with the support files of `dumps`, each problem once in a session.
    fn warn_once(&self, dumps: &[(Dump<'_>, Arc<Support>)], project: &Path) -> Vec<String> {
        let file = |dump: &Dump<'_>| shown_support_file(dump, project);
        let mut warnings = Vec::new();
        let mut memory = self.memory();
        let unread = dumps.iter().find(|(_, known)| **known == Support::Unknown);
        if let Some((dump, _)) = unread
            && !std::mem::replace(&mut memory.warned, true)
        {
            warnings.push(text::support_unknown(&file(dump)));
        }
        let two = dumps.windows(2).find_map(|pair| match pair {
            [(one, _), (other, _)] if one.root == other.root => Some((one, other)),
            _ => None,
        });
        if let Some((one, other)) = two
            && !std::mem::replace(&mut memory.warned_of_two, true)
        {
            warnings.push(text::two_support_files(&file(one), &file(other)));
        }
        warnings
    }

    /// The support of the object described by or owning `file`; `None`: its configuration is not on
    /// support, or it is no object of a dump. Reads files.
    pub fn object(&self, file: &Path) -> Option<ObjectSupport> {
        let dumps = self.dumps_of(file, Lookup::Metadata);
        let states = states(file, &dumps).into_iter().map(|(_, state, ..)| state);
        states.min_by_key(|state| (!state.guarded(), *state))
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
                let path = support_file(&project.join(root.source_dir()), root.format);
                let support = self.support(&path);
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

    /// The dumps on support `file` is in: the nearest one, and one above that keeps its objects
    /// where the nearest is. A directory counts twice if it has the support files of both formats.
    /// One of them may be left from another time or put there by an edit, and nobody knows which:
    /// all of them have a say.
    fn dumps_of<'a>(&self, file: &'a Path, lookup: Lookup) -> Vec<(Dump<'a>, Arc<Support>)> {
        let mut found: Vec<(Dump<'a>, Arc<Support>)> = Vec::new();
        for root in file.ancestors().skip(1) {
            let here = dumps_at(root).map(|dump| {
                let path = support_file(dump.root, dump.format);
                let support = match lookup {
                    Lookup::Edit => self.support(&path),
                    Lookup::Metadata => self.support_for_metadata(dump.root, &path),
                };
                (dump, support)
            });
            let here: Vec<_> = here.collect();
            let covers = found.last().is_none_or(|(inner, _)| {
                here.iter().any(|(outer, support)| {
                    **support != Support::Absent
                        && in_metadata(inner.root, outer.root, outer.format)
                })
            });
            if covers {
                found.extend(here);
            }
        }
        found.retain(|(_, support)| **support != Support::Absent);
        found
    }

    fn support(&self, path: &Path) -> Arc<Support> {
        self.remember_input(path);
        let resolved = path.canonicalize();
        self.support_at(path, resolved.as_deref().unwrap_or(path))
    }

    /// The name in the dump selects the format. Cache by source, size and modification time.
    fn support_at(&self, path: &Path, source: &Path) -> Arc<Support> {
        let stamp = match fs::metadata(source) {
            Ok(meta) if meta.is_file() => (meta.len(), meta.modified().ok()),
            Err(e) if e.kind() == ErrorKind::NotFound && !occupied(path) => {
                return Arc::new(Support::Absent);
            }
            _ => return Arc::new(Support::Unknown),
        };
        let mut memory = self.memory();
        if let Some(known) = memory.files.get(path)
            && known.source == source
            && known.stamp == stamp
        {
            return Arc::clone(&known.support);
        }
        let support = Arc::new(read(source, path.ends_with(edt::DISTR)));
        let entry = Cached {
            source: source.to_owned(),
            stamp,
            support: Arc::clone(&support),
            shared: Arc::default(),
        };
        memory.files.insert(path.to_owned(), entry);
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

/// The support file of `dump` as a message names it: by its place from `project`, like the objects.
fn shown_support_file(dump: &Dump<'_>, project: &Path) -> String {
    let file = support_file(dump.root, dump.format);
    let inside = file.strip_prefix(dump.root).unwrap_or(&file);
    full_name(&relative(dump.root, project), &display_path(inside))
}

fn read(path: &Path, distribution: bool) -> Support {
    let text = head(path, parse::MAX_BYTES + 1)
        .filter(|bytes| bytes.len() as u64 <= parse::MAX_BYTES)
        .and_then(|bytes| String::from_utf8(bytes).ok());
    match text {
        None => Support::Unknown,
        Some(text) if distribution => distr::parse(&text),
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
    let formats = FORMATS.into_iter();
    formats.filter_map(move |format| dump_at(root, format))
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

/// Recognize a support input by its last two components, without file system access.
fn input_parts(file: &Path) -> Option<(&Path, &'static str, &'static str)> {
    let dir = file.parent()?;
    let name = SUPPORT_FILES
        .into_iter()
        .find(|name| is_named(file.file_name(), name))?;
    let mut own = FORMATS.into_iter().map(own_dir);
    let own = own.find(|own| is_named(dir.file_name(), own))?;
    Some((dir.parent()?, own, name))
}

/// `file` as an object of its own if the state of the support is read from there, in a dump of any
/// format and also where there is no dump or no such file yet: written there, it would be read.
fn support_input(file: &Path, project: &Path) -> Option<LockedObject> {
    let (root, own, name) = input_parts(file)?;
    let name = format!("{own}/{name}");
    let place = relative(root, project);
    Some(LockedObject {
        name: full_name(&place, &name),
        key: (place, ObjectId::Named(name.into())),
        state: ObjectSupport::SupportFile,
    })
}

type Found<'a> = (Owner, ObjectSupport, &'a Dump<'a>, &'a Support);

/// What `dumps` say about the object of `file`: of two in one directory each is asked by the support
/// files of both, since either may be the one that knows the object.
fn states<'a>(file: &Path, dumps: &'a [(Dump<'a>, Arc<Support>)]) -> Vec<Found<'a>> {
    let mut found = Vec::new();
    for (dump, _) in dumps {
        for (_, support) in dumps.iter().filter(|(other, _)| other.root == dump.root) {
            let state = state_of(file, dump, support);
            found.extend(state.map(|(owner, state)| (owner, state, dump, &**support)));
        }
    }
    found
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
