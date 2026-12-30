//! `/fork`: a second journal that goes on in the same server conversation from the same message.
//! The conversation is a tree there (a user message under an older answer starts a branch), so
//! nothing is copied on the server. Two journals then use one conversation: it may be deleted
//! only with the last of them ([`conversation_in_use`]).

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use super::check::{at_path, check_error};
use super::reader::{checked_journal_files, parse_journal};
use super::{JournalWriter, SessionMeta, create_private_dir, read_journal, same_base_url};
use crate::rewind::BACKUPS_EXT;

/// Writes the journal of a new session that goes on from where the session of `source` is now:
/// its own id and header, then every complete line of `source`, and the kept contents of files.
/// Returns the new journal. Use [`fork_journal_with_report`] to report missing rewind copies.
///
/// To fork from an earlier message, resume the result and go back there (`/rewind`).
pub fn fork_journal(data_dir: &Path, source: &Path) -> io::Result<PathBuf> {
    fork_journal_with_report(data_dir, source).map(|(path, _)| path)
}

/// As [`fork_journal`], with the number of failures sharing rewind copies. If the directory
/// itself was inaccessible the number is unknown, but the fork is still usable.
pub fn fork_journal_with_report(
    data_dir: &Path,
    source: &Path,
) -> io::Result<(PathBuf, Option<usize>)> {
    fork_journal_for_account(data_dir, source, None)
}

/// A fork starts a new journal with the current account, even on resuming an older journal.
/// Without a current account, preserve the label from the original header.
pub fn fork_journal_for_account(
    data_dir: &Path,
    source: &Path,
    account: Option<String>,
) -> io::Result<(PathBuf, Option<usize>)> {
    let from = read_journal(source).map_err(io::Error::other)?.meta;
    let bytes = fs::read(source)?;
    // After the header, up to the last line that was written whole.
    let start = bytes.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
    let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let mut meta = SessionMeta::new(from.cwd, from.project_root, from.base_url);
    meta.account = account.unwrap_or(from.account);
    let writer = JournalWriter::create(data_dir, &meta)?;
    let path = writer.path().map(Path::to_path_buf);
    writer.into_inner().write_all(&bytes[start..end])?;
    let path = path.ok_or_else(|| io::Error::other("a journal without a path"))?;
    let failures = share_backups(source, &path).ok();
    Ok((path, failures))
}

/// Gives the new session the kept contents of files ([`crate::rewind::Backups`]). They never
/// change, so a link is enough where the file system has them.
fn share_backups(source: &Path, fork: &Path) -> io::Result<usize> {
    let backups = source.with_extension(BACKUPS_EXT);
    let kept = match fs::read_dir(&backups) {
        Err(e) if e.kind() == io::ErrorKind::NotFound && !backups.try_exists()? => return Ok(0),
        result => result?,
    };
    let dir = fork.with_extension(BACKUPS_EXT);
    create_private_dir(&dir)?;
    let mut failures = 0;
    for file in kept {
        if file.and_then(|entry| share_one(&entry, &dir)).is_err() {
            failures += 1;
        }
    }
    Ok(failures)
}

fn share_one(file: &fs::DirEntry, dir: &Path) -> io::Result<()> {
    if !file.file_type()?.is_file() {
        return Err(io::Error::other("not a regular backup file"));
    }
    let copy = dir.join(file.file_name());
    match fs::hard_link(file.path(), &copy) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => copy_new(&mut fs::File::open(file.path())?, &copy),
    }
}

/// The new fork owns this directory. Even where hard links are unavailable, create the
/// destination exclusively and clean up only a file we just created.
fn copy_new(source: &mut impl io::Read, path: &Path) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut target = options.open(path)?;
    if let Err(error) = io::copy(source, &mut target) {
        drop(target);
        let _ = fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

/// Only the expected path of `except` is excluded. A copy in another directory can still use
/// the conversation on `base_url`. On error keep both the conversation and its journal.
pub fn conversation_in_use(
    data_dir: &Path,
    conversation: &str,
    except: &str,
    base_url: &str,
) -> io::Result<bool> {
    let own = super::journal_path(data_dir, except);
    let mut shared = false;
    for file in checked_journal_files(data_dir)? {
        if own.as_deref() != Some(file.path.as_path()) {
            // Even a known fork must not mask a failed check of another journal.
            shared |= uses(&file.path, conversation, base_url)?;
        }
    }
    Ok(shared)
}

fn uses(path: &Path, conversation: &str, base_url: &str) -> io::Result<bool> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        // Another retention worker may have removed this journal since the listing.
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(at_path(path, &e)),
    };
    snapshot_uses(path, &bytes, conversation, base_url)
}

fn snapshot_uses(
    path: &Path,
    bytes: &[u8],
    conversation: &str,
    base_url: &str,
) -> io::Result<bool> {
    // The cheap test first: most journals never mention it.
    if !String::from_utf8_lossy(bytes).contains(conversation) {
        return Ok(false);
    }
    // Do not reopen the path. If this snapshot shows a shared conversation, retention
    // checks again under the removal lock.
    let journal = parse_journal(path, bytes).map_err(check_error)?;
    Ok(same_base_url(&journal.meta.base_url, base_url)
        && journal.conversations().iter().any(|c| c == conversation))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PermissionMode;
    use crate::protocol::Event;
    use crate::session::{JournalSink, SessionState, journal_path};

    /// A journal with a message, the conversations `left` behind by `/new` and the current one.
    fn journal(data: &Path, left: &[&str], current: &str, message: &str) -> (String, PathBuf) {
        let meta = SessionMeta::new("/w".into(), "/p".into(), "http://x".into());
        let mut writer = JournalWriter::create(data, &meta).unwrap();
        for conversation in left {
            writer
                .event(&Event::ConversationStarted {
                    conversation_uuid: (*conversation).to_owned(),
                })
                .unwrap();
        }
        writer.event(&Event::user(message.to_owned())).unwrap();
        writer
            .state(&SessionState {
                conversation_uuid: Some(current.to_owned()),
                leaf_uuid: Some("a1".into()),
                unconfirmed_calls: Vec::new(),
                pending_calls: Vec::new(),
                preamble_due: false,
                mode: PermissionMode::Ask,
                title: Some("Название".into()),
                extra_dirs: Vec::new(),
            })
            .unwrap();
        (meta.session_id, writer.path().unwrap().to_path_buf())
    }

    #[test]
    fn a_fork_has_its_own_id_and_everything_else_of_the_source() {
        let data = tempfile::tempdir().unwrap();
        let (id, source) = journal(data.path(), &["c-old"], "c-new", "вопрос");
        // A line torn by a crash is not copied.
        let mut torn = fs::OpenOptions::new().append(true).open(&source).unwrap();
        torn.write_all(b"{\"ts\":").unwrap();
        drop(torn);
        let (path, failures) = fork_journal_with_report(data.path(), &source).unwrap();
        assert_eq!(failures, Some(0));
        let (old, new) = (read_journal(&source).unwrap(), read_journal(&path).unwrap());
        assert_ne!(new.meta.session_id, id);
        assert_eq!(new.meta.cwd, old.meta.cwd);
        assert_eq!(new.meta.project_root, old.meta.project_root);
        assert_eq!(new.meta.base_url, old.meta.base_url);
        assert_eq!(new.records, old.records);
        assert_eq!(new.last_state, old.last_state);
        assert!(new.warnings.is_empty(), "{:?}", new.warnings);
        assert!(fs::read(&path).unwrap().ends_with(b"\n"));
    }

    #[test]
    fn a_failed_backup_does_not_stop_the_remaining_copies_or_overwrite_a_target() {
        let data = tempfile::tempdir().unwrap();
        let source = data.path().join("old.jsonl");
        let fork = data.path().join("new.jsonl");
        let from = source.with_extension(BACKUPS_EXT);
        let to = fork.with_extension(BACKUPS_EXT);
        fs::create_dir(&from).unwrap();
        fs::create_dir_all(to.join("blocked")).unwrap();
        fs::write(to.join("occupied"), "mine").unwrap();
        for name in ["blocked", "occupied", "good"] {
            fs::write(from.join(name), "saved").unwrap();
        }
        let failures = share_backups(&source, &fork).unwrap();
        assert_eq!(fs::read(to.join("good")).unwrap(), b"saved");
        assert_eq!(fs::read(to.join("occupied")).unwrap(), b"mine");
        assert_eq!(failures, 2);
    }

    #[test]
    fn copy_fallback_cleans_up_its_own_partial_file_and_never_replaces_a_copy() {
        use std::io::Read as _;

        struct Failure;
        impl io::Read for Failure {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::other("read failed"))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("copy");
        let mut broken = b"part".as_slice().chain(Failure);
        assert!(copy_new(&mut broken, &path).is_err());
        assert!(!path.exists());
        copy_new(&mut b"saved".as_slice(), &path).unwrap();
        assert!(copy_new(&mut b"other".as_slice(), &path).is_err());
        assert_eq!(fs::read(path).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_journal_is_a_failed_check_even_with_a_known_fork() {
        use std::os::unix::fs::PermissionsExt;

        let data = tempfile::tempdir().unwrap();
        let (first, _) = journal(data.path(), &[], "shared", "one");
        journal(data.path(), &[], "shared", "two");
        let (_, other) = journal(data.path(), &[], "other", "three");
        fs::set_permissions(&other, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = fs::read(&other).is_err();
        let result = conversation_in_use(data.path(), "shared", &first, "http://x");
        fs::set_permissions(&other, fs::Permissions::from_mode(0o600)).unwrap();
        if denied {
            let error = result.unwrap_err().to_string();
            assert!(error.contains(&other.display().to_string()), "{error}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_month_may_hide_a_shared_conversation() {
        use std::os::unix::fs::PermissionsExt;

        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        let (first, path) = journal(data, &[], "shared", "one");
        let (_, other) = journal(data, &[], "shared", "two");
        let month = path.parent().unwrap();
        let hidden = month
            .parent()
            .unwrap()
            .join(if month.ends_with("01") { "02" } else { "01" });
        fs::create_dir_all(&hidden).unwrap();
        fs::rename(&other, hidden.join(other.file_name().unwrap())).unwrap();
        fs::set_permissions(&hidden, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = fs::read_dir(&hidden).is_err();
        let in_use = conversation_in_use(data, "shared", &first, "http://x");
        let listed = super::super::list_journal_files(data);
        fs::set_permissions(&hidden, fs::Permissions::from_mode(0o700)).unwrap();
        if denied {
            assert!(in_use.is_err());
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].session_id, first);
        }
    }

    #[test]
    fn a_journal_removed_after_reading_is_checked_from_its_snapshot() {
        let data = tempfile::tempdir().unwrap();
        let (_, path) = journal(data.path(), &[], "shared", "mentioned");
        let bytes = fs::read(&path).unwrap();
        // Another worker removes the journal between the read and the conversation check.
        fs::remove_file(&path).unwrap();
        assert!(snapshot_uses(&path, &bytes, "shared", "http://x").unwrap());
        assert!(!snapshot_uses(&path, &bytes, "mentioned", "http://x").unwrap());
        assert!(!uses(&path, "shared", "http://x").unwrap());
    }

    #[test]
    fn a_conversation_is_in_use_while_another_journal_has_it() {
        let data = tempfile::tempdir().unwrap();
        let data = data.path();
        let (first, _) = journal(data, &["c-old"], "c-shared", "вопрос");
        let (second, _) = journal(data, &[], "c-shared", "про c-mentioned");
        // A trailing `/` of the base URL names the same server.
        let in_use = |conversation: &str, except: &str| {
            conversation_in_use(data, conversation, except, "http://x/").unwrap()
        };
        // The same id on another server is another conversation.
        let elsewhere = "http://other";
        assert!(!conversation_in_use(data, "c-shared", &first, elsewhere).unwrap());
        assert!(in_use("c-shared", &first));
        assert!(in_use("c-shared", &second));
        // Left behind by `/new`: still the first journal's.
        assert!(in_use("c-old", &second));
        assert!(!in_use("c-old", &first));
        // A mention in a message is not a use.
        assert!(!in_use("c-mentioned", &first));
        // A journal that cannot be read may use what it mentions.
        let broken = journal_path(data, "20260101T000000Z-aaaaaa").unwrap();
        fs::create_dir_all(broken.parent().unwrap()).unwrap();
        fs::write(&broken, "не журнал: c-lost\n").unwrap();
        assert!(conversation_in_use(data, "c-lost", &first, "http://x").is_err());
        assert!(!in_use("c-other", &first));
    }
}
