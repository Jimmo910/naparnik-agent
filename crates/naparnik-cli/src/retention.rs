//! Retention of old sessions, started by every command that talks to the server (`exec`, the
//! dialogue, `resume`, `--continue`).
//!
//! Sessions whose journal was last written more than `sessions.keep_days` days ago
//! ([`expired_sessions`]) are removed in a background task: every server conversation of each
//! (also the ones `/new` left behind) is deleted, and its journal file is removed right after all
//! the `DELETE`s succeeded or answered 404 (a journal without a conversation is removed at once).
//! A conversation that another journal uses too (`/fork`) is not deleted: it goes with the last
//! of them ([`conversation_in_use`]), and such sessions are removed one at a time.
//! Archived sessions and journals outside the path given by their header are left alone.
//! A session brought back from the archive has a new term.
//! `naparnik sessions delete` removes one session by the same two steps ([`clear_server`], then
//! [`remove_files`]), but asks about a conversation the server answers 404 to.
//! Only journals recorded against the current base URL are touched; the others are kept. At most [`RETENTION_PARALLEL`] deletions
//! run at a time; the whole job is capped at [`RETENTION_CAP`]. It never delays the start and
//! never fails the run: errors are silent, and what was not removed is tried again next time.
//! At exit the run waits for the job only until [`RETENTION_CAP`] since its start is over
//! ([`Retention::finish`]); whatever is still running then is dropped. The session being run is
//! never touched: it is protected by id, and so is every session the dialogue switches to with
//! `/resume` while the job runs ([`Retention::protect`]); a session the job has already started
//! removing cannot be switched to. A session is removed only under its lock
//! ([`naparnik_core::session::SessionLock`], taken before the journal is read and held until
//! its files are gone): a session another process runs is skipped, and nobody can open one
//! while it is being removed. The job also removes what the agents of crashed sessions left
//! ([`crate::agents::sweep`]).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use naparnik_api::{ApiError, ErrorKind};
use naparnik_core::backend::Backend;
use naparnik_core::protocol::Event;
use naparnik_core::session::{
    JournalSummary, LockError, SessionLock, conversation_in_use, expired_sessions, journal_path,
    read_journal, remove_journal_files, same_base_url, sessions_dir, still_expired,
};
use tokio::sync::Semaphore;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::agents;

/// The longest the retention job runs (and the longest a run waits for it at exit).
pub const RETENTION_CAP: Duration = Duration::from_secs(10);
/// Conversations deleted at the same time.
pub const RETENTION_PARALLEL: usize = 4;

/// The sessions the job must leave alone and the ones it has started removing; shared between
/// the job and the front end, so that a session is either protected or taken, never both.
#[derive(Debug, Default)]
pub struct Claims {
    sets: Mutex<ClaimSets>,
}

#[derive(Debug, Default)]
struct ClaimSets {
    protected: HashSet<String>,
    taken: HashSet<String>,
}

impl Claims {
    /// Claims with `session_id` protected.
    pub fn protecting(session_id: &str) -> Arc<Self> {
        let claims = Arc::new(Self::default());
        claims.protect(session_id);
        claims
    }

    fn sets(&self) -> std::sync::MutexGuard<'_, ClaimSets> {
        self.sets.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The front end is going to run `session_id`: the job must not remove it. `false` when the
    /// job has already started removing it.
    pub fn protect(&self, session_id: &str) -> bool {
        let mut sets = self.sets();
        if sets.taken.contains(session_id) {
            return false;
        }
        sets.protected.insert(session_id.to_owned());
        true
    }

    /// Only one worker can claim an unprotected session.
    fn take<'a>(&'a self, session_id: &'a str) -> Option<Claim<'a>> {
        let mut sets = self.sets();
        if sets.protected.contains(session_id) || !sets.taken.insert(session_id.to_owned()) {
            return None;
        }
        Some(Claim {
            claims: self,
            session_id,
            removed: false,
        })
    }
}

/// Dropped before the session lock, including on a read error or timeout.
struct Claim<'a> {
    claims: &'a Claims,
    session_id: &'a str,
    removed: bool,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if !self.removed {
            self.claims.sets().taken.remove(self.session_id);
        }
    }
}

/// The time the ages of sessions and of history lines are compared with.
pub fn wall_clock() -> SystemTime {
    SystemTime::now()
}

/// The running retention job.
pub struct Retention {
    task: JoinHandle<()>,
    deadline: Instant,
    claims: Arc<Claims>,
}

/// The program's data directory and the write roots at this start.
pub(crate) struct Locations {
    pub(crate) data: PathBuf,
    pub(crate) writable: Arc<[PathBuf]>,
}

impl Retention {
    /// Starts the job on the current runtime; returns at once. `current`: the id of the session
    /// being run, never removed.
    #[expect(clippy::needless_pass_by_value)] // gates: existing offender
    pub(crate) fn spawn(
        locations: Locations,
        keep_days: u32,
        base_url: String,
        backend: Arc<dyn Backend>,
        current: String,
        events: tokio::sync::mpsc::UnboundedSender<Event>,
    ) -> Self {
        let deadline = Instant::now() + RETENTION_CAP;
        let claims = Claims::protecting(&current);
        let job_claims = Arc::clone(&claims);
        let task = tokio::spawn(async move {
            let job = async {
                // First what agents left in a crash: that needs no server.
                agents::sweep(&locations.data, &events, &locations.writable).await;
                run(
                    locations,
                    keep_days,
                    &base_url,
                    backend,
                    job_claims,
                    wall_clock(),
                    RETENTION_PARALLEL,
                )
                .await;
            };
            let _ = tokio::time::timeout_at(deadline, job).await;
        });
        Self {
            task,
            deadline,
            claims,
        }
    }

    /// Keeps `session_id` (a session the dialogue switches to) from being removed. `false` when
    /// the job has already started removing it.
    pub fn protect(&self, session_id: &str) -> bool {
        self.claims.protect(session_id)
    }

    /// Waits for the job, but not past [`RETENTION_CAP`] since it started.
    pub async fn finish(self) {
        let _ = tokio::time::timeout_at(self.deadline, self.task).await;
    }
}

/// The job: removes the sessions expired at `now` except the protected ones (checked right
/// before each removal starts); returns the journals removed.
async fn run(
    locations: Locations,
    keep_days: u32,
    base_url: &str,
    backend: Arc<dyn Backend>,
    claims: Arc<Claims>,
    now: SystemTime,
    parallel: usize,
) -> Vec<PathBuf> {
    let data = locations.data.clone();
    let listed = tokio::task::spawn_blocking(move || expired_sessions(&data, keep_days, now)).await;
    let Ok(expired) = listed else {
        return Vec::new();
    };
    let permits = Arc::new(Semaphore::new(parallel.max(1)));
    // Sessions that share a conversation take turns.
    let shared = Arc::new(tokio::sync::Mutex::new(()));
    let mut jobs = JoinSet::new();
    // A journal of another server is not ours to clean: its conversations live there.
    for session in expired
        .into_iter()
        .filter(|s| same_base_url(&s.base_url, base_url))
    {
        let backend = Arc::clone(&backend);
        let permits = Arc::clone(&permits);
        let claims = Arc::clone(&claims);
        let shared = Arc::clone(&shared);
        let data_dir = locations.data.clone();
        let writable = Arc::clone(&locations.writable);
        jobs.spawn(async move {
            let _permit = permits.acquire_owned().await.ok()?;
            // A journal another process runs right now is left alone; the lock is held until
            // the files are removed, so nobody opens the session meanwhile.
            let _lock = SessionLock::acquire(&session.path).ok()?;
            // A renamed copy must not claim the original session's id.
            if journal_path(&data_dir, &session.session_id)? != session.path {
                return None;
            }
            // Another process may have resumed, archived or restored it since the listing.
            if !still_expired(&session.path, keep_days, now) {
                return None;
            }
            let mut claim = claims.take(&session.session_id)?;
            // Every conversation of the session, also the ones `/new` left behind.
            let path = session.path.clone();
            let journal = tokio::task::spawn_blocking(move || read_journal(&path))
                .await
                .ok()?
                .ok()?;
            let conversations = journal.conversations();
            remove(
                backend.as_ref(),
                &data_dir,
                &session,
                &conversations,
                &shared,
                &writable,
            )
            .await
            .ok()?;
            claim.removed = true;
            drop(claim);
            Some(session.path)
        });
    }
    let mut removed = Vec::new();
    while let Some(done) = jobs.join_next().await {
        if let Ok(Some(path)) = done {
            removed.push(path);
        }
    }
    removed
}

/// Why a session is where it was; its removal can be tried again.
#[derive(Debug)]
pub enum Kept {
    /// The server did not delete a conversation; `deleted` were deleted before it.
    Server { error: ApiError, deleted: usize },
    /// The journal or what is kept beside it could not be removed; `deleted` conversations of
    /// the session are gone from the server.
    Files { error: io::Error, deleted: usize },
    /// The look at the other journals did not finish.
    Unchecked(io::Error),
    /// Another removal is checking or deleting shared conversations.
    Busy,
}

/// Paths may contain terminal controls or line breaks.
pub(crate) fn check_detail(error: &io::Error) -> String {
    naparnik_core::display::sanitize(&error.to_string()).replace('\n', "\\n")
}

/// What the server did with the conversations of a session.
#[derive(Debug)]
pub struct Cleared<'a> {
    /// Already deleted. A check after a question must not request their deletion again.
    pub deleted: Vec<String>,
    /// Those it does not know (404): deleted before, or of another API key.
    pub missing: Vec<String>,
    /// How many stay for the other journals.
    pub shared: usize,
    /// Held until the journal is gone. Release the file before waking the next worker.
    _turn: Option<(SessionLock, tokio::sync::MutexGuard<'a, ()>)>,
}

/// Shared by cleanup and manual deletions in every process using this data directory.
fn removal_lock(data_dir: &Path) -> Result<SessionLock, Kept> {
    SessionLock::acquire(&sessions_dir(data_dir).join("removal")).map_err(|error| match error {
        LockError::Held { .. } => Kept::Busy,
        error => Kept::Unchecked(io::Error::other(error)),
    })
}

/// Deletes the conversations of a session that no other journal uses, then its journal and the
/// patches of its agents. The caller holds the lock of the session. `Ok`: how many
/// conversations stay on the server for the other journals; `Err`: the journal stays. A
/// conversation the server does not know counts as deleted.
pub async fn remove(
    backend: &dyn Backend,
    data_dir: &Path,
    session: &JournalSummary,
    conversations: &[String],
    shared: &tokio::sync::Mutex<()>,
    writable: &[PathBuf],
) -> Result<usize, Kept> {
    let cleared = clear_server(backend, data_dir, session, conversations, shared).await?;
    let kept = cleared.shared;
    remove_files(data_dir, session, cleared, writable).await?;
    Ok(kept)
}

/// The first step of [`remove`]: the server.
pub async fn clear_server<'a>(
    backend: &dyn Backend,
    data_dir: &Path,
    session: &JournalSummary,
    conversations: &[String],
    shared: &'a tokio::sync::Mutex<()>,
) -> Result<Cleared<'a>, Kept> {
    let mut own = unused_elsewhere(data_dir, session, conversations).await?;
    let mut turn = None;
    if own.len() < conversations.len() {
        // Looked at again in turn: the other journal may be gone by now, and of two sessions
        // removed together the second must still delete what they shared.
        let worker = shared.lock().await;
        turn = Some((removal_lock(data_dir)?, worker));
        own = unused_elsewhere(data_dir, session, conversations).await?;
    }
    let elsewhere = conversations.len() - own.len();
    let mut deleted = Vec::new();
    let mut missing = Vec::new();
    for conversation in own {
        match backend.delete_conversation(&conversation).await {
            Ok(()) => deleted.push(conversation),
            Err(e) if e.kind() == ErrorKind::NotFound => missing.push(conversation),
            Err(error) => {
                return Err(Kept::Server {
                    error,
                    deleted: deleted.len(),
                });
            }
        }
    }
    Ok(Cleared {
        deleted,
        missing,
        shared: elsewhere,
        _turn: turn,
    })
}

/// The second step of [`remove`]: the journal with what is kept beside it, then the patches of
/// the agents.
pub async fn remove_files(
    data_dir: &Path,
    session: &JournalSummary,
    cleared: Cleared<'_>,
    writable: &[PathBuf],
) -> Result<(), Kept> {
    let failed = remove_journal_files(std::slice::from_ref(&session.path)).pop();
    if let Some((_, error)) = failed {
        let deleted = cleared.deleted.len();
        return Err(Kept::Files { error, deleted });
    }
    drop(cleared);
    agents::sweep_session(data_dir, &session.session_id, writable).await;
    Ok(())
}

/// Those of `conversations` that only the journal of `session` uses on its server.
async fn unused_elsewhere(
    data_dir: &Path,
    session: &JournalSummary,
    conversations: &[String],
) -> Result<Vec<String>, Kept> {
    let data_dir = data_dir.to_path_buf();
    let (id, base_url) = (session.session_id.clone(), session.base_url.clone());
    let conversations = conversations.to_vec();
    tokio::task::spawn_blocking(move || {
        let mut own = Vec::new();
        for conversation in conversations {
            let shared = conversation_in_use(&data_dir, &conversation, &id, &base_url)
                .map_err(Kept::Unchecked)?;
            if !shared {
                own.push(conversation);
            }
        }
        Ok(own)
    })
    .await
    .map_err(|error| Kept::Unchecked(error.into()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use naparnik_api::ApiError;
    use naparnik_core::config::PermissionMode;
    use naparnik_core::session::{JournalSink, JournalWriter, SessionMeta, SessionState};
    use naparnik_testkit::{BackendCall, ScriptedBackend};

    const DAY: Duration = Duration::from_secs(86_400);

    fn locations(data: &Path) -> Locations {
        Locations {
            data: data.to_owned(),
            writable: Arc::default(),
        }
    }

    /// A journal of a session started and last written `age` ago, with `conversation`.
    fn journal(
        data: &std::path::Path,
        age: Duration,
        conversation: Option<&str>,
    ) -> (String, PathBuf) {
        let at = SystemTime::now() - age;
        let meta = SessionMeta::at(at, "/p".into(), "/p".into(), "http://x".into());
        let mut writer = JournalWriter::create(data, &meta).unwrap();
        writer
            .state(&SessionState {
                conversation_uuid: conversation.map(str::to_owned),
                leaf_uuid: None,
                unconfirmed_calls: Vec::new(),
                pending_calls: Vec::new(),
                preamble_due: false,
                mode: PermissionMode::Ask,
                title: None,
                extra_dirs: Vec::new(),
            })
            .unwrap();
        let path = writer.path().unwrap().to_path_buf();
        drop(writer);
        set_modified(&path, at);
        (meta.session_id, path)
    }

    fn set_modified(path: &Path, at: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    fn api_error(status: u16, error_type: &str) -> ApiError {
        ApiError::from_http_body(
            status,
            format!(r#"{{"error":"x","error_type":"{error_type}"}}"#).as_bytes(),
        )
    }

    #[tokio::test]
    async fn removes_a_journal_only_after_its_conversation_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        // Newest expired first: that is the order of the deletions with one at a time.
        let (deleted_id, deleted) = journal(data, 31 * DAY, Some("c-deleted"));
        let (_, missing) = journal(data, 32 * DAY, Some("c-missing"));
        let (failing_id, failing) = journal(data, 33 * DAY, Some("c-failing"));
        let (_, empty) = journal(data, 34 * DAY, None);
        let (current, current_path) = journal(data, 35 * DAY, Some("c-current"));
        let (_, recent) = journal(data, 2 * DAY, Some("c-recent"));
        // The patches of the agents live as long as their session.
        let patches = [&deleted_id, &failing_id].map(|id| data.join("agents").join(id));
        for dir in &patches {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("agent-1.patch"), "p").unwrap();
        }

        let backend = ScriptedBackend::new();
        backend
            .expect_delete(Ok(()))
            .expect_delete(Err(api_error(404, "not_found")))
            .expect_delete(Err(api_error(500, "internal_error")));
        let claims = Claims::protecting(&current);
        let mut removed = run(
            locations(data),
            30,
            "http://x",
            backend.shared(),
            Arc::clone(&claims),
            SystemTime::now(),
            1,
        )
        .await;
        backend.verify();
        let deletes: Vec<String> = backend
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                BackendCall::DeleteConversation { conversation } => Some(conversation),
                _ => None,
            })
            .collect();
        assert_eq!(deletes, ["c-deleted", "c-missing", "c-failing"]);
        assert!(claims.protect(&failing_id));

        removed.sort();
        let mut want = vec![deleted.clone(), missing.clone(), empty.clone()];
        want.sort();
        assert_eq!(removed, want);
        assert!(!patches[0].exists() && patches[1].join("agent-1.patch").exists());
        for gone in [&deleted, &missing, &empty] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        for kept in [&failing, &current_path, &recent] {
            assert!(kept.exists(), "{}", kept.display());
        }
    }

    /// The job as the program starts it, over `data`.
    async fn run_now(data: &std::path::Path, backend: &ScriptedBackend) -> Vec<PathBuf> {
        run(
            locations(data),
            30,
            "http://x",
            backend.shared(),
            Arc::new(Claims::default()),
            SystemTime::now(),
            RETENTION_PARALLEL,
        )
        .await
    }

    #[tokio::test]
    async fn cleanup_keeps_a_renamed_journal_with_or_without_the_original() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (id, original) = journal(data, 31 * DAY, Some("c"));
        let last = if id.ends_with('a') { 'b' } else { 'a' };
        let renamed = original.with_file_name(format!("{}{last}.jsonl", &id[..id.len() - 1]));
        let modified = original.metadata().unwrap().modified().unwrap();
        std::fs::rename(&original, &renamed).unwrap();
        set_modified(&renamed, modified);
        let backups = renamed.with_extension(naparnik_core::rewind::BACKUPS_EXT);
        std::fs::create_dir(&backups).unwrap();
        let backend = ScriptedBackend::new();
        assert!(run_now(data, &backend).await.is_empty());
        assert!(renamed.exists() && backups.exists());

        std::fs::copy(&renamed, &original).unwrap();
        set_modified(&original, modified);
        assert_eq!(run_now(data, &backend).await, [original]);
        assert!(renamed.exists() && backups.exists());
        assert!(backend.calls().is_empty());
        backend.verify();
    }

    #[tokio::test]
    async fn a_copy_with_the_same_name_in_another_folder_keeps_the_conversation() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, original) = journal(data, 31 * DAY, Some("c"));
        let folder = sessions_dir(data).join("2026-backup").join("12");
        std::fs::create_dir_all(&folder).unwrap();
        let copy = folder.join(original.file_name().unwrap());
        std::fs::copy(&original, &copy).unwrap();
        set_modified(&copy, original.metadata().unwrap().modified().unwrap());

        let backend = ScriptedBackend::new();
        assert_eq!(run_now(data, &backend).await, [original]);
        assert!(copy.exists());
        assert!(backend.calls().is_empty());
        backend.verify();
    }

    #[tokio::test]
    async fn independent_removals_take_turns_until_the_first_journal_is_gone() {
        use naparnik_core::session::summarize;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, first) = journal(data, 31 * DAY, Some("c-shared"));
        let (_, second) = journal(data, 32 * DAY, Some("c-shared"));
        let first = summarize(&first).unwrap();
        let second = summarize(&second).unwrap();
        let conversations = ["c-shared".to_owned()];
        let backend = ScriptedBackend::new();
        let one = tokio::sync::Mutex::new(());
        let two = tokio::sync::Mutex::new(());
        let cleared = clear_server(&backend, data, &first, &conversations, &one)
            .await
            .unwrap();
        assert_eq!(cleared.shared, 1);
        let other = clear_server(&backend, data, &second, &conversations, &two).await;
        assert!(other.is_err(), "{other:?}");
        assert!(run_now(data, &backend).await.is_empty());
        assert!(first.path.exists() && second.path.exists());
        assert!(backend.calls().is_empty());

        remove_files(data, &first, cleared, &[]).await.unwrap();
        backend.expect_delete(Ok(()));
        let kept = remove(&backend, data, &second, &conversations, &two, &[])
            .await
            .unwrap();
        assert_eq!(kept, 0);
        assert!(!first.path.exists() && !second.path.exists());
        backend.verify();
    }

    /// `/fork`: two journals go on in one server conversation. Removing one of them must not
    /// delete it while the other is there; the last one deletes it.
    #[tokio::test]
    async fn a_conversation_another_journal_uses_is_not_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, old) = journal(data, 31 * DAY, Some("c-shared"));
        let (_, fork) = journal(data, 2 * DAY, Some("c-shared"));
        // Nothing is expected: a DELETE fails the test.
        let backend = ScriptedBackend::new();
        assert_eq!(run_now(data, &backend).await, [old]);
        assert!(backend.calls().is_empty(), "{:?}", backend.calls());
        backend.verify();
        assert!(fork.exists());

        // The other one expires too: it is the last, so the conversation goes with it.
        std::fs::File::options()
            .write(true)
            .open(&fork)
            .unwrap()
            .set_modified(SystemTime::now() - 31 * DAY)
            .unwrap();
        let backend = ScriptedBackend::new();
        backend.expect_delete(Ok(()));
        assert_eq!(run_now(data, &backend).await, [fork]);
        backend.verify();
    }

    /// Both expire in one run: one DELETE, and neither journal is left behind.
    #[tokio::test]
    async fn a_shared_conversation_of_two_expired_sessions_is_deleted_once() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        journal(data, 31 * DAY, Some("c-shared"));
        journal(data, 32 * DAY, Some("c-shared"));
        let backend = ScriptedBackend::new();
        backend.expect_delete(Ok(()));
        assert_eq!(run_now(data, &backend).await.len(), 2);
        backend.verify();
        assert_eq!(backend.calls().len(), 1);
    }

    #[tokio::test]
    async fn keep_days_zero_keeps_everything() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, old) = journal(tmp.path(), 400 * DAY, None);
        let backend = ScriptedBackend::new();
        let removed = run(
            locations(tmp.path()),
            0,
            "http://x",
            backend.shared(),
            Arc::new(Claims::default()),
            SystemTime::now(),
            4,
        )
        .await;
        assert!(removed.is_empty());
        assert!(old.exists());
    }

    #[tokio::test]
    async fn a_session_protected_later_is_kept_and_a_removed_one_cannot_be_protected() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (switched, switched_path) = journal(data, 40 * DAY, Some("c-switched"));
        let (gone, gone_path) = journal(data, 41 * DAY, Some("c-gone"));
        let claims = Claims::protecting("the-current-one");
        // The dialogue switched to `switched` with /resume before the job reached it.
        assert!(claims.protect(&switched));
        let backend = ScriptedBackend::new();
        backend.expect_delete(Ok(()));
        let removed = run(
            locations(data),
            30,
            "http://x",
            backend.shared(),
            Arc::clone(&claims),
            SystemTime::now(),
            1,
        )
        .await;
        backend.verify();
        assert_eq!(removed, std::slice::from_ref(&gone_path));
        assert!(switched_path.exists());
        assert!(!gone_path.exists());
        // The job took `gone`: switching to it is refused.
        assert!(!claims.protect(&gone));
        assert!(claims.protect(&switched));
    }

    #[tokio::test]
    async fn a_session_can_be_resumed_after_a_failed_check() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (id, old) = journal(data, 31 * DAY, Some("c-old"));
        let (_, broken) = journal(data, DAY, None);
        std::fs::write(&broken, "bad header mentioning c-old").unwrap();
        let claims = Claims::protecting("current");
        let backend = ScriptedBackend::new();
        let removed = run(
            locations(data),
            30,
            "http://x",
            backend.shared(),
            Arc::clone(&claims),
            SystemTime::now(),
            1,
        )
        .await;
        assert!(removed.is_empty());
        assert!(backend.calls().is_empty());
        assert!(old.exists() && broken.exists());
        assert!(claims.protect(&id));
    }

    #[test]
    fn an_unfinished_claim_excludes_other_workers_and_resume_until_dropped() {
        let claims = Claims::default();
        let claim = claims.take("old").unwrap();
        assert!(claims.take("old").is_none());
        assert!(!claims.protect("old"));
        drop(claim);
        assert!(claims.protect("old"));
        assert!(claims.take("old").is_none());
    }

    #[tokio::test]
    async fn a_journal_locked_by_another_process_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, busy) = journal(data, 40 * DAY, Some("c-busy"));
        let lock = naparnik_core::session::SessionLock::acquire(&busy).unwrap();
        let backend = ScriptedBackend::new();
        let removed = run(
            locations(data),
            30,
            "http://x",
            backend.shared(),
            Arc::new(Claims::default()),
            SystemTime::now(),
            4,
        )
        .await;
        backend.verify();
        assert!(removed.is_empty());
        assert!(backend.calls().is_empty(), "{:?}", backend.calls());
        assert!(busy.exists());
        drop(lock);
    }

    /// Delegates to a scripted backend; on every delete it tries to open the session of
    /// `journal` and records whether that was refused. If it can, it resumes the session
    /// and releases its lock before the next deletion.
    struct Probing {
        inner: Arc<dyn Backend>,
        journal: PathBuf,
        refused: Mutex<Vec<bool>>,
    }

    #[async_trait::async_trait]
    impl Backend for Probing {
        async fn create_conversation(
            &self,
            params: &naparnik_api::ConversationParams,
        ) -> Result<String, ApiError> {
            self.inner.create_conversation(params).await
        }
        async fn send(
            &self,
            conversation: &str,
            message: &naparnik_api::OutgoingMessage,
        ) -> Result<naparnik_api::EventStream, ApiError> {
            self.inner.send(conversation, message).await
        }
        async fn budget(&self) -> Result<naparnik_api::Budget, ApiError> {
            self.inner.budget().await
        }
        async fn compact(
            &self,
            conversation: &str,
            instruction: &str,
        ) -> Result<naparnik_api::CompactStatus, ApiError> {
            self.inner.compact(conversation, instruction).await
        }
        async fn context_tokens(
            &self,
            conversation: &str,
        ) -> Result<Option<naparnik_api::ContextTokens>, ApiError> {
            self.inner.context_tokens(conversation).await
        }
        async fn delete_conversation(&self, conversation: &str) -> Result<(), ApiError> {
            let lock = SessionLock::acquire(&self.journal);
            self.refused.lock().unwrap().push(lock.is_err());
            if let Ok(_lock) = lock {
                let mut state = read_journal(&self.journal).unwrap().last_state.unwrap();
                state.leaf_uuid = Some("a-new".into());
                JournalWriter::append(&self.journal)
                    .unwrap()
                    .state(&state)
                    .unwrap();
            }
            self.inner.delete_conversation(conversation).await
        }
        async fn get_conversation(
            &self,
            conversation: &str,
        ) -> Result<Vec<naparnik_api::ConversationMessage>, ApiError> {
            self.inner.get_conversation(conversation).await
        }
    }

    #[tokio::test]
    async fn retention_rechecks_the_age_after_another_process_has_finished() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, old) = journal(data, 31 * DAY, Some("c-old"));
        let (_, resumed) = journal(data, 32 * DAY, Some("c-resumed"));
        let scripted = ScriptedBackend::new();
        scripted.expect_delete(Ok(()));
        let probing = Arc::new(Probing {
            inner: scripted.shared(),
            journal: resumed.clone(),
            refused: Mutex::new(Vec::new()),
        });
        let removed = run(
            locations(data),
            30,
            "http://x",
            probing.clone(),
            Arc::new(Claims::default()),
            SystemTime::now(),
            1,
        )
        .await;
        assert_eq!(*probing.refused.lock().unwrap(), [false]);
        scripted.verify();
        assert_eq!(removed, [old]);
        let state = read_journal(&resumed).unwrap().last_state.unwrap();
        assert_eq!(state.leaf_uuid.as_deref(), Some("a-new"));
    }

    #[tokio::test]
    async fn the_session_stays_locked_while_it_is_being_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, old) = journal(data, 40 * DAY, Some("c-old"));
        let scripted = ScriptedBackend::new();
        scripted.expect_delete(Ok(()));
        let probing = Arc::new(Probing {
            inner: scripted.shared(),
            journal: old.clone(),
            refused: Mutex::new(Vec::new()),
        });
        let removed = run(
            locations(data),
            30,
            "http://x",
            Arc::clone(&probing) as Arc<dyn Backend>,
            Arc::new(Claims::default()),
            SystemTime::now(),
            1,
        )
        .await;
        scripted.verify();
        assert_eq!(removed, std::slice::from_ref(&old));
        // Opening the session during the DELETE was refused: the job held its lock.
        assert_eq!(*probing.refused.lock().unwrap(), [true]);
        assert!(!old.exists());
        assert!(!naparnik_core::session::lock_path(&old).exists());
    }

    #[tokio::test]
    async fn every_conversation_of_a_journal_is_deleted_and_other_servers_are_left_alone() {
        use naparnik_core::protocol::Event;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let at = SystemTime::now() - 40 * DAY;
        // `/new` left `c-first` behind; the last state names `c-second`.
        let meta = SessionMeta::at(at, "/p".into(), "/p".into(), "http://x/".into());
        let mut writer = JournalWriter::create(data, &meta).unwrap();
        for uuid in ["c-first", "c-second"] {
            writer
                .event(&Event::ConversationStarted {
                    conversation_uuid: uuid.into(),
                })
                .unwrap();
        }
        writer
            .state(&SessionState {
                conversation_uuid: Some("c-second".into()),
                leaf_uuid: None,
                unconfirmed_calls: Vec::new(),
                pending_calls: Vec::new(),
                preamble_due: false,
                mode: PermissionMode::Ask,
                title: None,
                extra_dirs: Vec::new(),
            })
            .unwrap();
        let both = writer.path().unwrap().to_path_buf();
        drop(writer);
        std::fs::File::options()
            .write(true)
            .open(&both)
            .unwrap()
            .set_modified(at)
            .unwrap();
        let other_meta = SessionMeta::at(at, "/p".into(), "/p".into(), "http://other".into());
        let other = JournalWriter::create(data, &other_meta)
            .unwrap()
            .path()
            .unwrap()
            .to_path_buf();
        std::fs::File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(at)
            .unwrap();

        let backend = ScriptedBackend::new();
        backend
            .expect_delete(Ok(()))
            .expect_delete(Err(api_error(404, "not_found")));
        let removed = run(
            locations(data),
            30,
            "http://x",
            backend.shared(),
            Arc::new(Claims::default()),
            SystemTime::now(),
            4,
        )
        .await;
        backend.verify();
        let deletes: Vec<String> = backend
            .calls()
            .into_iter()
            .filter_map(|c| match c {
                BackendCall::DeleteConversation { conversation } => Some(conversation),
                _ => None,
            })
            .collect();
        assert_eq!(deletes, ["c-first", "c-second"]);
        assert_eq!(removed, std::slice::from_ref(&both));
        assert!(!both.exists());
        assert!(other.exists(), "a journal of another server was touched");
    }
}
