//! What the code agents of a session keep on disk: `<data>/agents/<session id>/` with their
//! copies of the project while they work and their patches (`agent-<n>.patch`, a record of each in
//! `agent-<n>.json`). A running session holds `session.lock` in it, so that [`sweep`] of another
//! process never touches a running agent. The records beside the copies survive a crash.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::protocol::Event;
use naparnik_core::sandbox::CommandSandbox;
use naparnik_core::session::{SessionLock, create_private_dir, is_session_id, journal_path};
use naparnik_tools::worktree::{self, Closed, Ignored, Litter, Patch, Worktree};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tokio::sync::mpsc::UnboundedSender;

use super::text;

const DIR: &str = "agents";
/// The lock is `session.lock`.
const LOCK: &str = "session";
/// Holds the project's path: a left copy is removed through its repository.
const PROJECT: &str = "project";
/// Holds the path of the original when the project is itself a copy (`--worktree`), which may be
/// gone; an older directory has no such file.
const ORIGINAL: &str = "original";
/// Holds as a JSON list all directories that commands of the session could write; an older directory
/// has no such file. Only the session itself writes it.
const WRITABLE: &str = "writable";
const COPY_PREFIX: &str = "naparnik-";
/// A [`sweep`] may hold the lock for a moment: tries and the pause between them.
const LOCK_TRIES: u32 = 50;
const LOCK_PAUSE: Duration = Duration::from_millis(100);

pub(super) struct Store {
    dir: PathBuf,
    project: PathBuf,
    /// The project itself or the one it is a copy of.
    original: PathBuf,
    /// Of the session.
    sandbox: Arc<CommandSandbox>,
    lock: Mutex<Option<SessionLock>>,
}

/// The session's project when reporting a copy, possibly at a later start in another project. For
/// a session in a copy (`--worktree`) it is the original, which stays when that copy is removed.
#[derive(Debug)]
pub(super) enum Project {
    Available(PathBuf),
    Unavailable(PathBuf),
    Unknown,
}

impl Project {
    fn at(path: PathBuf) -> Self {
        if !path.is_absolute() {
            Self::Unknown
        } else if path.is_dir() {
            Self::Available(path)
        } else {
            Self::Unavailable(path)
        }
    }

    pub(super) fn of_copy(root: &Path) -> Self {
        let read = |name: &str| fs::read_to_string(root.parent()?.join(name)).ok();
        let saved = read(ORIGINAL).or_else(|| read(PROJECT));
        saved.map_or(Self::Unknown, |path| Self::at(path.into()))
    }
}

/// A saved patch.
#[derive(Debug)]
pub(super) struct Record {
    /// `agent-<n>`, unique in the session.
    pub(super) agent: String,
    pub(super) patch: PathBuf,
    /// The agent was stopped before its end.
    pub(super) partial: bool,
    pub(super) applied: bool,
    /// The top directory of the repository, which `files` are relative to.
    pub(super) top: PathBuf,
    pub(super) files: Vec<String>,
    /// [`Patch::submodules`].
    pub(super) submodules: Vec<String>,
    /// [`Patch::litter`].
    pub(super) litter: Litter,
    pub(super) ignored: Ignored,
}

impl Store {
    /// `original`: what `project` is a copy of, else `project` again.
    pub(super) fn new(
        data_dir: &Path,
        session_id: &str,
        project: &Path,
        original: &Path,
        sandbox: Arc<CommandSandbox>,
    ) -> Self {
        Self {
            dir: dir_of(data_dir, session_id),
            project: project.to_path_buf(),
            original: original.to_path_buf(),
            sandbox,
            lock: Mutex::new(None),
        }
    }

    pub(super) fn project(&self) -> Project {
        Project::at(self.original.clone())
    }

    /// Where no git for the copies is taken from ([`worktree`]): the directories commands may write
    /// now, and the original. With the data of the program, for the files that settings include.
    pub(super) fn closed(&self) -> Closed {
        Closed {
            writable: self.sandbox.policy().write_roots.clone(),
            earlier: Vec::new(),
            original: Some(self.original.clone()),
            data: data_of(&self.dir),
        }
    }

    /// [`Self::closed`] with the saved list. The caller holds [`Self::lock`]: the agents of the
    /// session share the file.
    fn closed_with_saved(&self) -> worktree::Result<Closed> {
        let mut closed = self.closed();
        closed.earlier = saved_roots(&self.dir)?;
        Ok(closed)
    }

    /// [`Self::closed_with_saved`]; the directories that commands may write now are saved too.
    async fn remember_roots(&self) -> worktree::Result<Closed> {
        let _guard = self.lock.lock().await;
        let closed = self.closed_with_saved()?;
        save_roots(&self.dir, &closed)?;
        Ok(closed)
    }

    /// Why [`Self::copy`] cannot work; looks only. `None` also when that is not known.
    pub(super) async fn obstacle(&self) -> Option<worktree::Error> {
        let closed = {
            let _guard = self.lock.lock().await;
            self.closed_with_saved()
        };
        let checked = match closed {
            Ok(closed) => worktree::check(&self.project, &self.dir, &closed).await,
            Err(error) => Err(error),
        };
        checked.err().filter(|error| !error.is_inconclusive())
    }

    /// A copy of the project's tracked files with the user's uncommitted changes. Not to be
    /// cancelled: a half-made copy could not be found again.
    pub(super) async fn copy(&self) -> worktree::Result<Worktree> {
        self.open().await?;
        let closed = self.remember_roots().await?;
        let tree = worktree::create(&self.project, &self.dir, &closed, &Default::default()).await?;
        // Protect the copy before the first edit, even if saving later fails for lack of space.
        let record = tree.root().with_extension("unsaved");
        let marked = tokio::task::spawn_blocking(move || fs::File::create_new(record).map(drop));
        if let Err(error) = marked.await.map_err(io::Error::other).flatten() {
            // No agent has worked in it yet.
            let _ = self.remove(&tree).await;
            return Err(error.into());
        }
        Ok(tree)
    }

    /// Removes a copy that no agent has worked in. What is left of it goes with the next sweep.
    pub(super) async fn discard(&self, tree: &Worktree) {
        if self.release(tree).await.is_ok() {
            let _ = self.remove(tree).await;
        }
    }

    /// Only after saving the patch or establishing that it is empty.
    pub(super) async fn release(&self, tree: &Worktree) -> io::Result<()> {
        let root = self.dir.join(tree.id());
        tokio::task::spawn_blocking(move || {
            fs::rename(
                root.with_extension("unsaved"),
                worktree::removal_record(&root),
            )
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(super) async fn finish(&self, tree: &Worktree) -> worktree::Result<Patch> {
        let closed = self.remember_roots().await?;
        worktree::finish(tree, &closed.writable, &Default::default()).await
    }

    /// Only after [`Self::release`] or when the initial record could not be made.
    pub(super) async fn remove(&self, tree: &Worktree) -> worktree::Result<()> {
        let closed = self.remember_roots().await?;
        worktree::remove(tree, &closed.writable, &Default::default()).await?;
        forget_copy(tree.root()).await;
        Ok(())
    }

    /// Takes the directory for the rest of the session.
    async fn open(&self) -> io::Result<()> {
        let mut lock = self.lock.lock().await;
        let mut tries = LOCK_TRIES;
        while lock.is_none() {
            create_private_dir(&self.dir)?;
            match SessionLock::acquire(&self.dir.join(LOCK)) {
                Ok(held) => {
                    for (name, path) in [(PROJECT, &self.project), (ORIGINAL, &self.original)] {
                        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
                        fs::write(self.dir.join(name), path)?;
                    }
                    *lock = Some(held);
                }
                Err(e) if tries == 0 => return Err(io::Error::other(e)),
                Err(_) => tokio::time::sleep(LOCK_PAUSE).await,
            }
            tries = tries.saturating_sub(1);
        }
        Ok(())
    }

    /// Saves `patch` (its files relative to `top`) under the next free name.
    pub(super) fn save(&self, patch: &Patch, partial: bool, top: &Path) -> io::Result<Record> {
        let mut n = 1;
        let (agent, path, mut file) = loop {
            let agent = format!("agent-{n}");
            let path = self.dir.join(format!("{agent}.patch"));
            match fs::File::create_new(&path) {
                Ok(file) => break (agent, path, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => n += 1,
                Err(e) => return Err(e),
            }
        };
        file.write_all(&patch.bytes)?;
        let record = Record {
            agent,
            patch: path,
            partial,
            applied: false,
            top: top.to_path_buf(),
            files: patch.files.iter().map(|file| file.path.clone()).collect(),
            submodules: patch.submodules.clone(),
            litter: patch.litter.clone(),
            ignored: patch.ignored.clone(),
        };
        self.write(&record)?;
        Ok(record)
    }

    fn write(&self, record: &Record) -> io::Result<()> {
        let top = record.top.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        let value = json!({
            "partial": record.partial,
            "applied": record.applied,
            "top": top,
            "files": record.files,
            "submodules": record.submodules,
            "litter": {"files": record.litter.files, "places": record.litter.places},
            "ignored": {
                "copies": record.ignored.copies,
                "moves": record.ignored.moves,
                "unchecked": record.ignored.unchecked,
                "kept": record.ignored.kept,
            },
        });
        fs::write(record.patch.with_extension("json"), value.to_string())
    }

    pub(super) fn mark_applied(&self, record: &Record) -> io::Result<()> {
        self.write(&Record {
            agent: record.agent.clone(),
            patch: record.patch.clone(),
            top: record.top.clone(),
            files: record.files.clone(),
            submodules: record.submodules.clone(),
            litter: record.litter.clone(),
            ignored: record.ignored.clone(),
            partial: record.partial,
            applied: true,
        })
    }

    pub(super) fn load(&self, agent: &str) -> Option<Record> {
        load(&self.dir, agent)
    }

    /// The patches of the session that are not applied yet.
    pub(super) fn unapplied(&self) -> Vec<Record> {
        unapplied(&self.dir)
    }
}

/// The list in [`WRITABLE`]. A missing one is normal for the first copy and for older sessions.
fn saved_roots(dir: &Path) -> worktree::Result<Vec<PathBuf>> {
    let file = dir.join(WRITABLE);
    let read = match fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| error.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.to_string()),
    };
    read.map_err(|error| worktree::Error::Roots { file, error })
}

/// Adds [`Closed::writable`] to the list `closed.earlier` read from [`WRITABLE`]. The file is
/// replaced only by a whole one.
fn save_roots(dir: &Path, closed: &Closed) -> io::Result<()> {
    let mut all = closed.clone();
    all.remember(&closed.writable);
    if all.earlier.len() == closed.earlier.len() {
        return Ok(());
    }
    let next = dir.join("writable.next");
    let mut file = fs::File::create(&next)?;
    file.write_all(&serde_json::to_vec(&all.earlier)?)?;
    file.sync_all()?;
    drop(file);
    fs::rename(next, dir.join(WRITABLE))
}

/// [`Store::closed`] of the session with the directory `dir`, for the removal of its copies by a
/// session whose commands may write `writable`: that one leaves the saved list as it is. Commands may
/// always write the temporary directory.
pub(super) fn closed_of(dir: &Path, writable: &[PathBuf]) -> worktree::Result<Closed> {
    let original = fs::read_to_string(dir.join(ORIGINAL)).ok();
    let mut writable = writable.to_vec();
    writable.push(std::env::temp_dir());
    Ok(Closed {
        writable,
        earlier: saved_roots(dir)?,
        original: original.map(PathBuf::from),
        data: data_of(dir),
    })
}

fn load(dir: &Path, agent: &str) -> Option<Record> {
    let number = agent.strip_prefix("agent-")?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let patch = dir.join(format!("{agent}.patch"));
    let bytes = fs::read(patch.with_extension("json")).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let names = |list: &Value| -> Option<Vec<String>> {
        let names = list.as_array()?.iter();
        names.map(|name| name.as_str().map(str::to_owned)).collect()
    };
    let litter = &value["litter"];
    let litter = Litter {
        files: litter["files"].as_u64().unwrap_or_default() as usize,
        places: names(&litter["places"]).unwrap_or_default(),
    };
    let ignored = &value["ignored"];
    Some(Record {
        agent: agent.to_owned(),
        patch,
        partial: value["partial"].as_bool()?,
        applied: value["applied"].as_bool()?,
        top: value["top"].as_str()?.into(),
        files: names(&value["files"])?,
        // Older records lack some or all of these fields.
        submodules: names(&value["submodules"]).unwrap_or_default(),
        litter,
        ignored: Ignored {
            copies: names(&ignored["copies"]).unwrap_or_default(),
            moves: serde_json::from_value(ignored["moves"].clone()).unwrap_or_default(),
            unchecked: names(&ignored["unchecked"]).unwrap_or_default(),
            kept: ignored["kept"].as_str().map(PathBuf::from),
        },
    })
}

fn unapplied(dir: &Path) -> Vec<Record> {
    let mut records: Vec<Record> = names(dir)
        .iter()
        .filter_map(|name| load(dir, name.strip_suffix(".json")?))
        .filter(|record| !record.applied)
        .collect();
    records.sort_by_key(|record| (record.agent.len(), record.agent.clone()));
    records
}

/// The patches made in the project at `top` that are not applied yet: each session that can go on
/// (its journal is there) with its agents.
pub(crate) fn unapplied_from(data_dir: &Path, top: &Path) -> Vec<(String, Vec<String>)> {
    let Ok(top) = top.canonicalize() else {
        return Vec::new();
    };
    let mut sessions = names(&data_dir.join(DIR));
    sessions.retain(|id| journal_path(data_dir, id).is_some_and(|journal| journal.exists()));
    sessions.sort();
    let agents = |id: &String| -> Vec<String> {
        let records = unapplied(&dir_of(data_dir, id)).into_iter();
        let made_here = records.filter(|record| record.top == top);
        made_here.map(|record| record.agent).collect()
    };
    let found = sessions.into_iter().map(|id| (agents(&id), id));
    found
        .filter(|(agents, _)| !agents.is_empty())
        .map(|(agents, id)| (id, agents))
        .collect()
}

/// Where the copies and patches of the agents of a session are.
pub(crate) fn dir_of(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join(DIR).join(session_id)
}

/// The data directory that `dir` is in, one of [`dir_of`].
fn data_of(dir: &Path) -> PathBuf {
    dir.ancestors().nth(2).unwrap_or(dir).to_owned()
}

fn names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// Removes what agents of sessions that do not run any more left: their copies, and the patches of
/// sessions whose journal is gone.
pub(crate) async fn sweep(data_dir: &Path, events: &UnboundedSender<Event>, writable: &[PathBuf]) {
    for session_id in names(&data_dir.join(DIR)) {
        sweep_one(data_dir, &session_id, Some(events), writable).await;
    }
}

async fn forget_copy(root: &Path) {
    let records = [worktree::removal_record(root), root.with_extension("kept")];
    let _ = tokio::task::spawn_blocking(move || records.map(fs::remove_file)).await;
}

/// Removes the copy `name` through the repository of `project`: with git, or without it when the saved
/// list of the session cannot be read.
async fn remove_through(
    project: &Path,
    dir: &Path,
    name: &str,
    writable: &[PathBuf],
) -> worktree::Result<()> {
    let never = Default::default();
    match closed_of(dir, writable) {
        Ok(closed) => worktree::remove_stale(project, dir, name, &closed, &never).await,
        Err(refusal) => worktree::without_git(project, dir, name, refusal, &never).await,
    }
}

/// Removes the copy `name` through the repository of the project, or of its original when the project
/// is gone. If neither is available, the copy stays for a retry until the session `is_deleted`: then
/// the record is enough.
async fn remove_copy(
    dir: &Path,
    name: &str,
    is_deleted: bool,
    writable: &[PathBuf],
) -> worktree::Result<()> {
    let mut failure = worktree::Error::NotRepository;
    let mut projects = Vec::new();
    for place in [PROJECT, ORIGINAL] {
        let Ok(project) = fs::read_to_string(dir.join(place)) else {
            continue;
        };
        let project = PathBuf::from(project);
        if projects.contains(&project) {
            continue;
        }
        if project.is_dir() {
            match remove_through(&project, dir, name, writable).await {
                Err(error @ worktree::Error::Registration(_)) => return Err(error),
                Err(error) => failure = error,
                Ok(()) => return Ok(()),
            }
        }
        projects.push(project);
    }
    if is_deleted {
        return worktree::remove_orphan(projects, dir, name, &Default::default()).await;
    }
    Err(failure)
}

/// Tells the user once about a copy that could not be removed.
fn report_left(root: &Path, error: &worktree::Error, events: Option<&UnboundedSender<Event>>) {
    let told = root.with_extension("kept");
    let Some(events) = events.filter(|_| !told.exists()) else {
        return;
    };
    let message = text::copy_left(root, error, &Project::of_copy(root));
    if events.send(Event::Warning { message }).is_ok() {
        let _ = fs::File::create_new(told);
    }
}

/// Removing a journal must not consume the warning due at the next start.
pub(crate) async fn sweep_session(data_dir: &Path, session_id: &str, writable: &[PathBuf]) {
    sweep_one(data_dir, session_id, None, writable).await;
}

async fn sweep_one(
    data_dir: &Path,
    session_id: &str,
    events: Option<&UnboundedSender<Event>>,
    writable: &[PathBuf],
) {
    let dir = dir_of(data_dir, session_id);
    if !is_session_id(session_id) || !dir.is_dir() {
        return;
    }
    if let Ok(lock) = SessionLock::acquire(&dir.join(LOCK)) {
        let journal = journal_path(data_dir, session_id);
        let is_deleted = journal.is_some_and(|journal| !journal.exists());
        sweep_locked(dir, is_deleted, lock, events, writable).await;
    }
}

/// `is_deleted`: the journal of the session is gone.
pub(super) async fn sweep_locked(
    dir: PathBuf,
    is_deleted: bool,
    lock: SessionLock,
    events: Option<&UnboundedSender<Event>>,
    writable: &[PathBuf],
) {
    let entries = names(&dir);
    let copies = || entries.iter().filter(|name| name.starts_with(COPY_PREFIX));
    // Report before any slow removal can use up the time of this sweep.
    if let Some(events) = events {
        for name in copies().filter(|name| !name.contains('.')) {
            report_once(&dir.join(name), events);
        }
    }
    // A partial removal can leave just the record and the Git registration.
    for record in copies() {
        if let Some(name) = record.strip_suffix(".ready")
            && dir
                .join(record)
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            let root = dir.join(name);
            match remove_copy(&dir, name, is_deleted, writable).await {
                Ok(()) => forget_copy(&root).await,
                Err(error) => report_left(&root, &error, events),
            }
        }
    }
    if is_deleted {
        let _ = tokio::task::spawn_blocking(move || expire(&dir, &entries, lock)).await;
    }
}

/// Older copies have no record. Without proof of a saved patch, keep them too.
fn report_once(root: &Path, events: &UnboundedSender<Event>) {
    let kept = root.with_extension("kept");
    if !root.is_dir() || kept.exists() || worktree::removal_record(root).exists() {
        return;
    }
    let warning = Event::Warning {
        message: text::unsaved(root, &Project::of_copy(root)),
    };
    if events.send(warning).is_err() {
        return;
    }
    let unsaved = root.with_extension("unsaved");
    if unsaved.exists() {
        let _ = fs::rename(unsaved, kept);
    } else {
        let _ = fs::File::create_new(kept);
    }
}

/// Never recursively remove a session. Its copies may outlive the journal.
fn expire(dir: &Path, entries: &[String], lock: SessionLock) {
    let left = entries.iter().any(|name| {
        name.starts_with(COPY_PREFIX)
            && (!name.contains('.') || name.ends_with(".ready"))
            && dir.join(name).try_exists().unwrap_or(true)
    });
    for name in entries {
        let file = dir.join(name);
        if file != lock.path() && (!left || name.starts_with("agent-")) {
            let _ = fs::remove_file(file);
        }
    }
    if !left {
        let path = lock.path().to_owned();
        drop(lock);
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir(dir);
    }
}
