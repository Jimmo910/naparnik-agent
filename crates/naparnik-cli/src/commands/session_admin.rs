//! `naparnik sessions delete|archive|unarchive`, and the same from the `/resume` list of the TUI.
//! The deletion is that of the retention job ([`retention::clear_server`], then
//! [`retention::remove_files`]), under the lock of the session: one that runs somewhere is not
//! touched. Unlike the job, a command does not take a 404 of the server for a deletion: the
//! dialogue may belong to another API key.

mod text;

use std::fs;
use std::io::{self, BufRead, IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail};
use naparnik_core::backend::Backend;
use naparnik_core::config::Dirs;
use naparnik_core::display::sanitize;
use naparnik_core::input_history::InputHistory;
use naparnik_core::rewind::BACKUPS_EXT;
use naparnik_core::session::{
    JournalSummary, SessionLock, archive, is_archived, journal_path, list_journal_files,
    read_journal, same_base_url, summarize, unarchive,
};
use naparnik_tui::host::HostReply;
use tokio::sync::Mutex;

use crate::agents;
use crate::cli::{Cli, SessionsCommand};
use crate::context::Context;
use crate::errors::{EXIT_OK, describe_api_error, render};
use crate::history;
use crate::retention::{self, Cleared, Kept};

use super::repl::parse_yes_no;

pub async fn run(cli: &Cli, command: &SessionsCommand) -> anyhow::Result<u8> {
    let data_dir = history::data_dir()?;
    let line = match command {
        SessionsCommand::Delete { id, yes } => delete_asked(cli, &data_dir, id, *yes).await?,
        SessionsCommand::Archive { id } => {
            set_archived(&own(&data_dir, &find(&data_dir, id)?)?, true)?
        }
        // Nothing but the mark of this very file goes, so a copy may come back too.
        SessionsCommand::Unarchive { id } => {
            set_archived(&summarize(&find(&data_dir, id)?)?, false)?
        }
    };
    println!("{line}");
    Ok(EXIT_OK)
}

/// The journal whose file name is the id `id` or begins with it, of any project (as
/// `naparnik sessions` lists them).
fn find(data_dir: &Path, id: &str) -> anyhow::Result<PathBuf> {
    let mut found = list_journal_files(data_dir);
    found.retain(|f| !id.is_empty() && f.session_id.starts_with(id));
    match found.as_slice() {
        [] => bail!("{} {}", crate::text::SESSION_NOT_FOUND, sanitize(id)),
        [one] => Ok(one.path.clone()),
        many => {
            let ids: Vec<&str> = many.iter().map(|f| f.session_id.as_str()).collect();
            bail!("{} {}", text::SESSION_ID_AMBIGUOUS, ids.join(", "))
        }
    }
}

/// The session of the journal at `path`, when the file is named by the id in its header. One
/// copied by hand under another name carries the id of its original, and what goes by the id
/// would hit the original: such a journal is neither deleted nor archived.
fn own(data_dir: &Path, path: &Path) -> anyhow::Result<JournalSummary> {
    let session = summarize(path)?;
    if journal_path(data_dir, &session.session_id).as_deref() == Some(path) {
        return Ok(session);
    }
    bail!(
        "{} {}",
        text::SESSION_ID_MISMATCH,
        sanitize(&path.display().to_string())
    )
}

/// `sessions delete`: asks unless `yes`; the line to show.
async fn delete_asked(cli: &Cli, data_dir: &Path, id: &str, yes: bool) -> anyhow::Result<String> {
    let session = own(data_dir, &find(data_dir, id)?)?;
    if !yes && !io::stdin().is_terminal() {
        bail!(text::SESSION_DELETE_NO_TERMINAL);
    }
    let ctx = Context::load(cli)?;
    let client = ctx.client()?;
    let base_url = &ctx.config.settings.base_url;
    check_server(&session, base_url)?;
    // Taken before the question: nobody opens the session while it is being answered.
    let _lock = SessionLock::acquire(&session.path)?;
    if !yes {
        let question = question(&ctx.dirs, &session);
        if !confirmed(&question, &mut io::stdin().lock(), &mut io::stderr())? {
            return Ok(text::SESSION_DELETE_CANCELLED.to_owned());
        }
    }
    let settings = &ctx.config.settings.sandbox;
    let policy = crate::session::sandbox_policy(&ctx.dirs, settings, &[], &ctx.config.project_root);
    let ask =
        |missing: &[String]| files_go(missing, yes, &mut io::stdin().lock(), &mut io::stderr());
    delete_confirmed(
        data_dir,
        base_url,
        &client,
        &session,
        &policy.write_roots,
        (!yes).then_some(ask),
    )
    .await
}

/// The caller keeps the session locked even while the user decides about its files.
async fn delete_confirmed(
    data_dir: &Path,
    base_url: &str,
    backend: &dyn Backend,
    session: &JournalSummary,
    writable: &[PathBuf],
    ask: Option<impl FnOnce(&[String]) -> io::Result<bool>>,
) -> anyhow::Result<String> {
    let turn = Mutex::new(());
    let clear = |done| on_server(data_dir, base_url, backend, session, &turn, done);
    let mut cleared = clear(Vec::new()).await?;
    if let Some(ask) = ask
        && !cleared.missing.is_empty()
    {
        let deleted = std::mem::take(&mut cleared.deleted);
        let missing = std::mem::take(&mut cleared.missing);
        drop(cleared);
        if !ask(&missing)? {
            let gone = deleted_before(deleted.len());
            return Ok(format!("{}{gone}", text::SESSION_FILES_KEPT));
        }
        // Other branches could have gone away while the removal lock was free.
        cleared = clear(deleted).await?;
    }
    remove_local(data_dir, session, cleared, writable).await
}

/// Whether the local files go although the server does not know the conversations `missing`:
/// asked, unless `yes` or there are none.
fn files_go(
    missing: &[String],
    yes: bool,
    input: &mut impl BufRead,
    out: &mut impl Write,
) -> io::Result<bool> {
    if missing.is_empty() || yes {
        return Ok(true);
    }
    let question = format!(
        "{}\n{} ",
        missing_line(missing),
        text::SESSION_DELETE_FILES_ANYWAY
    );
    confirmed(&question, input, out)
}

fn missing_line(missing: &[String]) -> String {
    let ids = missing.join(", ");
    format!("{}: {}", text::SESSION_DIALOG_MISSING, sanitize(&ids))
}

/// The conversations of a session of another server live there.
fn check_server(session: &JournalSummary, base_url: &str) -> anyhow::Result<()> {
    if same_base_url(&session.base_url, base_url) {
        return Ok(());
    }
    bail!(
        "{} {}",
        text::SESSION_DELETE_OTHER_SERVER,
        sanitize(&session.base_url)
    )
}

/// What is asked before a deletion: the title, the date, the project and the size, and that
/// the sent messages stay in the input history.
fn question(dirs: &Dirs, session: &JournalSummary) -> String {
    let kept = [
        session.path.clone(),
        session.path.with_extension(BACKUPS_EXT),
        agents::dir_of(&dirs.data, &session.session_id),
    ];
    let size: u64 = kept.iter().map(|path| bytes_at(path)).sum();
    format!(
        "{} {}\n  {}\n  {} {}\n{}\n{} {}. {} ",
        text::SESSION_WORD,
        session.session_id,
        history::label(session),
        text::SESSION_PROJECT,
        sanitize(&session.project_root.display().to_string()),
        history_stays(&dirs.data, &dirs.original(&session.project_root)),
        text::SESSION_DELETE_ASK,
        shown_size(size),
        text::SESSION_DELETE_ANSWERS,
    )
}

/// The input history is one file for the project (its copies for `--worktree` have that of the
/// original), not for the session: a deletion leaves it, so say where it is.
fn history_stays(data_dir: &Path, project_root: &Path) -> String {
    // The name of the file is made from the project's directory, which may be gone.
    let file = InputHistory::new(data_dir, project_root, 0, retention::wall_clock).map_or_else(
        |_| data_dir.join("history-*.jsonl"),
        |history| history.file().to_path_buf(),
    );
    let file = file.display().to_string();
    format!("{} {}", text::SESSION_HISTORY_STAYS, sanitize(&file))
}

/// The bytes of a file or of everything under a directory; 0 for what is not there.
fn bytes_at(path: &Path) -> u64 {
    let Ok(metadata) = path.symlink_metadata() else {
        return 0;
    };
    if !metadata.is_dir() {
        return metadata.len();
    }
    let entries = fs::read_dir(path).into_iter().flatten().flatten();
    entries.map(|entry| bytes_at(&entry.path())).sum()
}

fn shown_size(bytes: u64) -> String {
    const KIB: u64 = 1024;
    if bytes < KIB {
        format!("{bytes} {}", text::SIZE_BYTES)
    } else if bytes < KIB * KIB {
        format!("{} {}", bytes.div_ceil(KIB), text::SIZE_KIB)
    } else {
        format!("{} {}", bytes.div_ceil(KIB * KIB), text::SIZE_MIB)
    }
}

/// Writes the question and reads one line: only a yes is a yes.
fn confirmed(question: &str, input: &mut impl BufRead, out: &mut impl Write) -> io::Result<bool> {
    write!(out, "{question}")?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    Ok(parse_yes_no(&line) == Some(true))
}

/// The first step of a deletion of a locked session: its conversations on the server.
async fn on_server<'a>(
    data_dir: &Path,
    base_url: &str,
    backend: &dyn Backend,
    session: &JournalSummary,
    turn: &'a Mutex<()>,
    already_deleted: Vec<String>,
) -> anyhow::Result<Cleared<'a>> {
    check_server(session, base_url)?;
    let path = session.path.clone();
    let journal = tokio::task::spawn_blocking(move || read_journal(&path))
        .await?
        .map_err(|error| anyhow!("{error}{}", deleted_before(already_deleted.len())))?;
    let mut conversations = journal.conversations();
    conversations.retain(|id| !already_deleted.contains(id));
    let clear = || retention::clear_server(backend, data_dir, session, &conversations, turn);
    let result = match clear().await {
        // This attempt sent no server request. Give the other removal time to finish.
        Err(Kept::Busy) => {
            tokio::time::sleep(Duration::from_millis(250)).await;
            clear().await
        }
        result => result,
    };
    let mut cleared = result.map_err(|kept| refusal(kept, None, already_deleted.len()))?;
    cleared.deleted.extend(already_deleted);
    Ok(cleared)
}

/// The second step: the local files; the line to show.
async fn remove_local(
    data_dir: &Path,
    session: &JournalSummary,
    cleared: Cleared<'_>,
    writable: &[PathBuf],
) -> anyhow::Result<String> {
    let line = deleted_line(&session.session_id, cleared.shared, &cleared.missing);
    let copies = session.path.with_extension(BACKUPS_EXT);
    let had_copies = copies.exists();
    match retention::remove_files(data_dir, session, cleared, writable).await {
        Ok(()) => Ok(line),
        Err(kept) => Err(refusal(kept, had_copies.then(|| copies_gone(&copies)), 0)),
    }
}

fn deleted_line(id: &str, shared: usize, missing: &[String]) -> String {
    let mut line = format!("{} {id}", text::SESSION_DELETED);
    if shared > 0 {
        line.push_str(&format!(". {} {shared}", text::SESSION_SHARED_KEPT));
    }
    if !missing.is_empty() {
        line.push_str(&format!("\n{}", missing_line(missing)));
    }
    line
}

/// What is left of the copies for `/rewind` after a removal that failed.
fn copies_gone(copies: &Path) -> &'static str {
    if copies.exists() {
        text::SESSION_COPIES_PARTLY
    } else {
        text::SESSION_COPIES_GONE
    }
}

/// How many conversations are gone from the server, on a line of its own; nothing for none.
fn deleted_before(deleted: usize) -> String {
    if deleted == 0 {
        return String::new();
    }
    format!("\n{} {deleted}", text::SESSION_DIALOGS_DELETED)
}

/// Why the session is still there, and what of it is gone already.
fn refusal(kept: Kept, copies: Option<&str>, earlier: usize) -> anyhow::Error {
    let again = text::SESSION_DELETE_AGAIN;
    match kept {
        Kept::Busy => anyhow!(
            "{} {again}{}",
            text::SESSION_DELETE_BUSY,
            deleted_before(earlier)
        ),
        Kept::Server { error, deleted } => anyhow!(
            "{}: {}{}\n{again}",
            text::SESSION_DELETE_SERVER,
            describe_api_error(&error),
            deleted_before(earlier + deleted)
        ),
        Kept::Files { error, deleted } => anyhow!(
            "{}: {error}{}{}\n{again}",
            text::SESSION_DELETE_FILES,
            deleted_before(deleted),
            copies.map(|line| format!("\n{line}")).unwrap_or_default()
        ),
        Kept::Unchecked(error) if earlier > 0 => anyhow!(
            "{}. {}{}",
            text::SESSION_RECHECK_FAILED,
            retention::check_detail(&error),
            deleted_before(earlier)
        ),
        Kept::Unchecked(error) => anyhow!(
            "{}. {}",
            text::SESSION_DELETE_UNCHECKED,
            retention::check_detail(&error)
        ),
    }
}

/// Puts a session into the archive or brings it back, under its lock; the line to show.
fn set_archived(session: &JournalSummary, on: bool) -> anyhow::Result<String> {
    let _lock = SessionLock::acquire(&session.path)?;
    let id = &session.session_id;
    if on {
        archive(&session.path)?;
        return Ok(format!(
            "{} {id}. {} {id}",
            text::SESSION_ARCHIVED,
            text::SESSION_ARCHIVE_BACK
        ));
    }
    if !is_archived(&session.path) {
        return Ok(format!("{} {id}", text::SESSION_NOT_ARCHIVED));
    }
    unarchive(&session.path, retention::wall_clock())?;
    Ok(format!("{} {id}", text::SESSION_UNARCHIVED))
}

/// `/resume`, Del: the answered question; the list loses the session only when it is gone.
/// `path` is that of the row.
pub(super) async fn delete_listed(
    data_dir: &Path,
    base_url: &str,
    backend: &dyn Backend,
    path: PathBuf,
    writable: &[PathBuf],
) -> HostReply {
    let done = delete_row(data_dir, base_url, backend, &path, writable).await;
    listed_reply(path, done)
}

async fn delete_row(
    data_dir: &Path,
    base_url: &str,
    backend: &dyn Backend,
    path: &Path,
    writable: &[PathBuf],
) -> anyhow::Result<String> {
    let session = own(data_dir, path)?;
    let _lock = SessionLock::acquire(&session.path)?;
    let turn = Mutex::new(());
    let cleared = on_server(data_dir, base_url, backend, &session, &turn, Vec::new()).await?;
    if !cleared.missing.is_empty() {
        // The list has no second question: the command asks it.
        bail!(
            "{}{}\n{} {}",
            missing_line(&cleared.missing),
            deleted_before(cleared.deleted.len()),
            text::SESSION_DELETE_BY_COMMAND,
            session.session_id
        );
    }
    remove_local(data_dir, &session, cleared, writable).await
}

/// `/resume`, Ctrl+A.
pub(super) fn archive_listed(data_dir: &Path, path: PathBuf) -> HostReply {
    let done = own(data_dir, &path).and_then(|session| set_archived(&session, true));
    listed_reply(path, done)
}

fn listed_reply(path: PathBuf, done: anyhow::Result<String>) -> HostReply {
    match done {
        Ok(note) => HostReply::SessionGone { path, note },
        Err(e) => HostReply::SessionKept {
            path,
            why: render(&e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use naparnik_api::ApiError;
    use naparnik_core::protocol::Event;
    use naparnik_core::session::{JournalSink, JournalWriter, SessionMeta};
    use naparnik_testkit::ScriptedBackend;

    /// A journal of a session of the project `root` with `conversations`; its id and path.
    fn journal(data: &Path, root: &Path, conversations: &[&str]) -> (String, PathBuf) {
        let meta = SessionMeta::new(root.into(), root.into(), "http://x".into());
        let mut writer = JournalWriter::create(data, &meta).unwrap();
        for conversation in conversations {
            writer
                .event(&Event::ConversationStarted {
                    conversation_uuid: (*conversation).to_owned(),
                })
                .unwrap();
        }
        let path = writer.path().unwrap().to_path_buf();
        (meta.session_id, path)
    }

    fn api_error(status: u16, error_type: &str) -> ApiError {
        let body = format!(r#"{{"error":"x","error_type":"{error_type}"}}"#);
        ApiError::from_http_body(status, body.as_bytes())
    }

    /// Why the list keeps the session.
    fn why(reply: HostReply) -> String {
        match reply {
            HostReply::SessionKept { why, .. } => why,
            other => panic!("{other:?}"),
        }
    }

    fn gone(reply: &HostReply, expected: &Path) -> bool {
        matches!(reply, HostReply::SessionGone { path, .. } if path == expected)
    }

    /// The `/resume` list: a session leaves it only when it is gone.
    #[tokio::test]
    async fn the_list_hears_that_a_session_is_gone_only_when_it_is() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, path) = journal(data, data, &["c"]);
        let backend = ScriptedBackend::new();
        backend
            .expect_delete(Err(api_error(403, "forbidden")))
            .expect_delete(Ok(()));
        let server = backend.shared();

        let reply = delete_listed(data, "http://x", server.as_ref(), path.clone(), &[]).await;
        assert!(why(reply).contains(text::SESSION_DELETE_SERVER));
        assert!(path.exists());

        let reply = archive_listed(data, path.clone());
        assert!(gone(&reply, &path), "{reply:?}");
        assert!(is_archived(&path));

        let reply = delete_listed(data, "http://x", server.as_ref(), path.clone(), &[]).await;
        assert!(gone(&reply, &path), "{reply:?}");
        assert!(!path.exists());
        backend.verify();
    }

    #[tokio::test]
    async fn the_list_suggests_retrying_when_another_removal_is_still_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, first) = journal(data, data, &["shared"]);
        let (_, second) = journal(data, data, &["shared"]);
        let backend = ScriptedBackend::new();
        let turn = Mutex::new(());
        let session = own(data, &first).unwrap();
        let cleared = on_server(data, "http://x", &backend, &session, &turn, Vec::new())
            .await
            .unwrap();
        let reply = delete_listed(data, "http://x", &backend, second.clone(), &[]).await;
        let said = why(reply);
        assert!(said.contains(text::SESSION_DELETE_AGAIN), "{said}");
        assert!(first.exists() && second.exists());
        assert!(backend.calls().is_empty());
        drop(cleared);
        let reply = delete_listed(data, "http://x", &backend, second.clone(), &[]).await;
        assert!(gone(&reply, &second), "{reply:?}");
        assert!(first.exists() && !second.exists());
        backend.verify();
    }

    #[tokio::test]
    async fn the_list_removes_the_session_if_the_lock_is_released_during_the_pause() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, first) = journal(data, data, &["shared"]);
        let (_, second) = journal(data, data, &["shared"]);
        let backend = ScriptedBackend::new();
        let lock = SessionLock::acquire(&data.join("sessions/removal")).unwrap();
        let release = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(lock);
        };
        // If both timers are ready, release the lock before polling the retry.
        let ((), reply) = tokio::join!(
            biased;
            release,
            delete_listed(data, "http://x", &backend, second.clone(), &[])
        );
        assert!(gone(&reply, &second), "{reply:?}");
        assert!(first.exists() && !second.exists());
        assert!(backend.calls().is_empty());
        backend.verify();
    }

    #[tokio::test]
    async fn the_question_releases_the_removal_lock_and_a_yes_rechecks_the_fork() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, path) = journal(data, data, &["deleted", "missing", "shared"]);
        let (_, fork) = journal(data, data, &["shared"]);
        let session = own(data, &path).unwrap();
        let _lock = SessionLock::acquire(&path).unwrap();
        let backend = ScriptedBackend::new();
        backend
            .expect_delete(Ok(()))
            .expect_delete(Err(api_error(404, "not_found")))
            .expect_delete(Err(api_error(404, "not_found")))
            .expect_delete(Ok(()));
        let ask = |missing: &[String]| {
            assert_eq!(missing, ["missing"]);
            let _turn = SessionLock::acquire(&data.join("sessions/removal")).unwrap();
            fs::remove_file(&fork)?;
            Ok(true)
        };
        let line = delete_confirmed(data, "http://x", &backend, &session, &[], Some(ask))
            .await
            .unwrap();
        assert!(!path.exists());
        assert!(
            line.contains("missing") && !line.contains("deleted"),
            "{line}"
        );
        let deletes: Vec<_> = backend
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                naparnik_testkit::BackendCall::DeleteConversation { conversation } => {
                    Some(conversation)
                }
                _ => None,
            })
            .collect();
        assert_eq!(deletes, ["deleted", "missing", "missing", "shared"]);
        backend.verify();
    }

    #[tokio::test]
    async fn a_failed_recheck_keeps_the_journal_after_a_yes() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, path) = journal(data, data, &["deleted", "missing", "shared"]);
        let (_, fork) = journal(data, data, &["shared"]);
        let session = own(data, &path).unwrap();
        let backend = ScriptedBackend::new();
        backend
            .expect_delete(Ok(()))
            .expect_delete(Err(api_error(404, "not_found")));
        let ask = |_: &[String]| {
            fs::write(&fork, "broken header mentioning shared")?;
            Ok(true)
        };
        let error = delete_confirmed(data, "http://x", &backend, &session, &[], Some(ask))
            .await
            .unwrap_err();
        let said = render(&error);
        assert!(said.contains(&deleted_before(1)), "{said}");
        assert!(said.contains(&fork.display().to_string()), "{said}");
        assert!(path.exists() && fork.exists());
        backend.verify();
    }

    #[tokio::test]
    async fn the_list_keeps_every_conversation_if_the_last_check_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, path) = journal(data, data, &["first", "last"]);
        let (_, broken) = journal(data, data, &[]);
        fs::write(&broken, "bad header mentioning last").unwrap();
        let backend = ScriptedBackend::new();
        let server = backend.shared();
        let reply = delete_listed(data, "http://x", server.as_ref(), path.clone(), &[]).await;
        let said = why(reply);
        assert!(said.contains(text::SESSION_DELETE_UNCHECKED), "{said}");
        assert!(said.contains(&broken.display().to_string()), "{said}");
        assert!(said.contains("заголовка"), "{said}");
        assert!(backend.calls().is_empty());
        assert!(path.exists());
    }

    /// The id in the header of a copy is that of the original: nothing is done by it.
    #[tokio::test]
    async fn a_journal_copied_under_another_name_is_neither_deleted_nor_archived() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (id, original) = journal(data, data, &["c"]);
        let other = if id.ends_with('a') { "b" } else { "a" };
        let copy = original.with_file_name(format!("{}{other}.jsonl", &id[..id.len() - 1]));
        fs::copy(&original, &copy).unwrap();
        // Nothing is expected: a DELETE fails the test.
        let backend = ScriptedBackend::new();
        let server = backend.shared();

        let reply = delete_listed(data, "http://x", server.as_ref(), copy.clone(), &[]).await;
        let said = why(reply);
        assert!(said.contains(text::SESSION_ID_MISMATCH), "{said}");
        assert!(said.contains(&copy.display().to_string()), "{said}");
        let said = why(archive_listed(data, copy.clone()));
        assert!(said.contains(text::SESSION_ID_MISMATCH), "{said}");

        backend.verify();
        assert!(original.exists() && copy.exists());
        assert!(!is_archived(&original) && !is_archived(&copy));
    }

    /// The dialogue may belong to another API key: the list keeps the files.
    #[tokio::test]
    async fn a_conversation_the_server_does_not_know_keeps_the_listed_session() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (id, path) = journal(data, data, &["c-other-key"]);
        let backend = ScriptedBackend::new();
        backend.expect_delete(Err(api_error(404, "not_found")));
        let server = backend.shared();

        let said = why(delete_listed(data, "http://x", server.as_ref(), path.clone(), &[]).await);
        assert!(said.contains(text::SESSION_DIALOG_MISSING), "{said}");
        assert!(said.contains("c-other-key"), "{said}");
        let command = format!("{} {id}", text::SESSION_DELETE_BY_COMMAND);
        assert!(said.contains(&command), "{said}");
        backend.verify();
        assert!(path.exists());
    }

    #[tokio::test]
    async fn a_step_that_fails_late_says_what_is_gone_already() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let (_, path) = journal(data, data, &["c1", "c2"]);
        let backend = ScriptedBackend::new();
        backend
            .expect_delete(Ok(()))
            .expect_delete(Err(api_error(403, "forbidden")))
            .expect_delete(Ok(()))
            .expect_delete(Ok(()));
        let server = backend.shared();

        let said = why(delete_listed(data, "http://x", server.as_ref(), path.clone(), &[]).await);
        assert!(said.contains(&deleted_before(1)), "{said}");

        // A file where the directory of the copies should be: it cannot be removed.
        fs::write(path.with_extension(BACKUPS_EXT), "x").unwrap();
        let said = why(delete_listed(data, "http://x", server.as_ref(), path.clone(), &[]).await);
        assert!(said.contains(text::SESSION_DELETE_FILES), "{said}");
        assert!(said.contains(&deleted_before(2)), "{said}");
        assert!(said.contains(text::SESSION_COPIES_PARTLY), "{said}");
        backend.verify();
        assert!(path.exists());
    }

    #[test]
    fn the_files_of_an_unknown_conversation_go_only_after_a_yes() {
        let missing = ["c-gone".to_owned()];
        let ask = |missing: &[String], yes: bool, answer: &str| {
            let mut out = Vec::new();
            let go = files_go(missing, yes, &mut answer.as_bytes(), &mut out).unwrap();
            (go, String::from_utf8(out).unwrap())
        };
        assert_eq!(ask(&[], false, ""), (true, String::new()));
        assert_eq!(ask(&missing, true, ""), (true, String::new()));
        let (go, asked) = ask(&missing, false, "n\n");
        assert!(!go);
        assert!(asked.contains("c-gone"), "{asked}");
        assert!(ask(&missing, false, "y\n").0);
    }

    #[test]
    fn the_question_says_where_the_sent_messages_stay() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs::from_bases(tmp.path(), tmp.path());
        let project = tmp.path().join("project");
        fs::create_dir(&project).unwrap();
        // A copy for `--worktree` has no history of its own.
        let copy = dirs.open_copies(&project).unwrap().join("fix");
        fs::create_dir(&copy).unwrap();
        // This one was removed at the end of its session.
        let removed = copy.with_file_name("removed");
        let history = InputHistory::new(&dirs.data, &project, 0, retention::wall_clock).unwrap();
        let file = history.file().display().to_string();
        for root in [&project, &copy, &removed] {
            let (_, path) = journal(&dirs.data, root, &[]);
            let asked = question(&dirs, &summarize(&path).unwrap());
            assert!(asked.contains(text::SESSION_HISTORY_STAYS), "{asked}");
            assert!(asked.contains(&file), "{asked}");
        }
    }

    #[test]
    fn only_a_yes_deletes() {
        let ask = |answer: &str| {
            let mut out = Vec::new();
            let yes = confirmed("Удалить? ", &mut answer.as_bytes(), &mut out).unwrap();
            assert_eq!(out, "Удалить? ".as_bytes());
            yes
        };
        // "н" is the key of "y" with the Russian layout on.
        for answer in ["y\n", "Yes\n", "да\n", "н\n"] {
            assert!(ask(answer), "{answer}");
        }
        for answer in ["n\n", "нет\n", "\n", "", "a\n", "delete\n"] {
            assert!(!ask(answer), "{answer}");
        }
    }

    #[test]
    fn sizes_are_rounded_up_to_the_unit() {
        assert_eq!(shown_size(0), "0 Б");
        assert_eq!(shown_size(1023), "1023 Б");
        assert_eq!(shown_size(1025), "2 КБ");
        assert_eq!(shown_size(3 * 1024 * 1024), "3 МБ");
    }
}
