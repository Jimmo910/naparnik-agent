//! What the front ends do with the journal of the running session: `/export`, `/copy` and
//! `/fork`; and the deletion of `exec`, which spares a conversation another session uses.

mod text;

use std::fs::OpenOptions;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use naparnik_api::Diagnostics;
use naparnik_core::display::{as_written, sanitize};
use naparnik_core::permissions::{PathGuard, PathVerdict};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::rewind::Mark;
use naparnik_core::sandbox;
use naparnik_core::session::{
    Journal, JournalSink, SessionState, StoppedAt, conversation_in_use, fork_journal_for_account,
    last_answer, last_code_block, markdown, read_journal,
};
use naparnik_core::slash::CopyWhat;

use crate::context::Context;
use crate::session::{self, DELETE_TIMEOUT, Session};
use crate::text as common;

/// The engine drops the sink on error. Readers of the same session retain the flag.
struct Tracked<S> {
    inner: S,
    failed: Arc<AtomicBool>,
}

impl<S> Tracked<S> {
    fn write(&mut self, f: impl FnOnce(&mut S) -> io::Result<()>) -> io::Result<()> {
        f(&mut self.inner).inspect_err(|_| self.failed.store(true, Ordering::Relaxed))
    }
}

impl<S: JournalSink> JournalSink for Tracked<S> {
    fn op(&mut self, op: &Op) -> io::Result<()> {
        self.write(|s| s.op(op))
    }

    fn event(&mut self, event: &Event) -> io::Result<()> {
        self.write(|s| s.event(event))
    }

    fn mark(&mut self, mark: &Mark) -> io::Result<()> {
        self.write(|s| s.mark(mark))
    }

    fn diagnostics(&mut self, diagnostics: &Diagnostics) -> io::Result<()> {
        self.write(|s| s.diagnostics(diagnostics))
    }

    fn cut_answer(&mut self, text: &str, place: &StoppedAt) -> io::Result<()> {
        self.write(|s| s.cut_answer(text, place))
    }

    fn state(&mut self, state: &SessionState) -> io::Result<()> {
        self.write(|s| s.state(state))
    }
}

pub(crate) fn track(
    inner: impl JournalSink + 'static,
    failed: &Arc<AtomicBool>,
) -> Box<dyn JournalSink> {
    Box::new(Tracked {
        inner,
        failed: Arc::clone(failed),
    })
}

/// The host lives as long as the session. A path alone cannot tell it whether writes stopped.
pub(crate) struct Current {
    pub(crate) path: Option<PathBuf>,
    account: String,
    failed: Arc<AtomicBool>,
}

impl Session {
    pub(crate) fn journal(&self) -> Current {
        Current {
            path: self.journal_path.clone(),
            account: self.account.clone(),
            failed: Arc::clone(&self.journal_failed),
        }
    }
}

impl Current {
    fn check(&self) -> Result<(), String> {
        if self.failed.load(Ordering::Relaxed) {
            return Err(text::WRITE_FAILED.to_owned());
        }
        Ok(())
    }

    /// The journal must still be current when the read finishes.
    async fn read(&self) -> Result<Journal, String> {
        self.check()?;
        let path = self.path.clone().ok_or(common::NO_JOURNAL)?;
        let result = blocking(move || read_journal(&path).map_err(|e| e.to_string())).await;
        self.check()?;
        result
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Where `/export` was asked to write.
#[derive(Clone, Copy)]
pub(crate) struct Export<'a> {
    /// The argument; empty: a name with the session's id in the project directory.
    pub file: &'a str,
    pub cwd: &'a Path,
    pub project_root: &'a Path,
}

impl Export<'_> {
    fn target(&self, session_id: &str) -> PathBuf {
        if self.file.is_empty() {
            return self.project_root.join(format!("naparnik-{session_id}.md"));
        }
        let home = self.file.strip_prefix("~/").zip(sandbox::home_dir());
        home.map_or_else(|| self.cwd.join(self.file), |(rest, home)| home.join(rest))
    }
}

/// `/export`: the conversation as Markdown in a new file; an existing one is never overwritten,
/// and a secret path (`guard`) is not written. The texts are as written, without control
/// characters. `Ok`: the line to show and the warning about the text; `Err`: the line to show.
pub(crate) async fn export(
    journal: &Current,
    what: Export<'_>,
    guard: &PathGuard,
) -> Result<String, String> {
    let journal = journal.read().await?;
    let path = what.target(&journal.meta.session_id);
    let shown = sanitize(&path.display().to_string()).into_owned();
    if guard.check(&path, what.cwd, true) == PathVerdict::Secret {
        return Err(format!("{} {shown}", common::EXPORT_SECRET));
    }
    let written = as_written(&markdown(&journal));
    let warning = common::text_warning(&written, common::KEPT_SAVED);
    blocking(move || {
        write_new(&path, &written.text).map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => format!("{} {shown}", common::EXPORT_EXISTS),
            _ => format!("{} {shown}: {e}", common::EXPORT_FAILED),
        })?;
        let line = format!("{} {shown}", common::EXPORTED);
        Ok(with_warning(&line, warning.as_deref()))
    })
    .await
}

fn write_new(path: &Path, content: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(content.as_bytes())
}

/// `line` with the warning about the text on the line after it.
pub(crate) fn with_warning(line: &str, warning: Option<&str>) -> String {
    warning.map_or_else(|| line.to_owned(), |warning| format!("{line}\n{warning}"))
}

/// What `/copy` puts on the clipboard, as written and without control characters, and the
/// warning to show once it is there.
pub(crate) async fn copy_text(
    journal: &Current,
    what: CopyWhat,
) -> Result<(String, Option<String>), String> {
    let journal = journal.read().await?;
    let found = match what {
        CopyWhat::Answer => last_answer(&journal).ok_or(common::COPY_NO_ANSWER),
        CopyWhat::Code => last_code_block(&journal).ok_or(common::COPY_NO_CODE),
    }?;
    let written = as_written(&found.replace("\r\n", "\n"));
    let warning = common::text_warning(&written, common::KEPT_COPIED);
    Ok((written.text, warning))
}

/// A new branch of the session.
#[derive(Debug)]
pub(crate) struct Forked {
    pub session_id: String,
    /// Its journal.
    pub path: PathBuf,
    /// The lines to show.
    pub note: String,
}

/// `/fork`: the journal of a new session that goes on from the same message of the same server
/// conversation; the caller switches to it.
pub(crate) async fn fork(data_dir: &Path, journal: &Current) -> Result<Forked, String> {
    let source = journal.read().await?;
    let conversation = source.last_state.and_then(|s| s.conversation_uuid);
    if conversation.is_none() {
        return Err(text::FORK_NOTHING.to_owned());
    }
    let data_dir = data_dir.to_path_buf();
    let from = source.path;
    let account = journal.account.clone();
    let (path, failures) = blocking(move || {
        fork_journal_for_account(&data_dir, &from, Some(account))
            .map_err(|e| format!("{}: {e}", text::FORK_FAILED))
    })
    .await?;
    let session_id = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let note = text::forked(&session_id, &source.meta.session_id);
    let note = match failures {
        Some(0) => note,
        Some(n) => format!("{note}\n{} ({n}).", text::FORK_MISSING),
        None => format!("{note}\n{}", text::FORK_BACKUPS_UNAVAILABLE),
    };
    Ok(Forked {
        session_id,
        path,
        note,
    })
}

/// Deletes the conversation of `exec` on exit, unless the journal of another session (a fork)
/// uses it on the same server.
pub(crate) async fn delete_unshared(ctx: &Context, session: &Session, conversation: &str) {
    let data_dir = ctx.dirs.data.clone();
    let base_url = ctx.config.settings.base_url.clone();
    let (id, uuid) = (session.session_id.clone(), conversation.to_owned());
    let shared = blocking(move || {
        conversation_in_use(&data_dir, &uuid, &id, &base_url).map_err(|e| e.to_string())
    })
    .await;
    match shared {
        Ok(false) => {
            session::delete_conversation(&session.client, conversation, DELETE_TIMEOUT).await;
        }
        Ok(true) => eprintln!("{}", kept_message(text::EXEC_KEPT_SHARED, conversation)),
        Err(_) => eprintln!("{}", kept_message(text::EXEC_KEPT_UNCHECKED, conversation)),
    }
}

fn kept_message(reason: &str, conversation: &str) -> String {
    format!("{reason} {}", sanitize(conversation))
}

#[cfg(test)]
mod tests {
    use naparnik_core::config::PermissionMode;
    use naparnik_core::session::{JournalWriter, SessionMeta};

    use super::*;

    #[test]
    fn kept_conversation_messages_use_the_same_id_format() {
        for reason in [text::EXEC_KEPT_SHARED, text::EXEC_KEPT_UNCHECKED] {
            assert_eq!(
                kept_message(reason, "first\rsecond\x1b"),
                format!(r"{reason} first\x0dsecond\x1b")
            );
        }
    }

    struct FailsAt {
        call: usize,
        seen: Vec<&'static str>,
    }

    impl FailsAt {
        fn record(&mut self, name: &'static str) -> io::Result<()> {
            self.seen.push(name);
            if self.seen.len() == self.call {
                return Err(io::Error::other("write failed"));
            }
            Ok(())
        }
    }

    impl JournalSink for FailsAt {
        fn op(&mut self, _: &Op) -> io::Result<()> {
            self.record("op")
        }

        fn event(&mut self, _: &Event) -> io::Result<()> {
            self.record("event")
        }

        fn mark(&mut self, _: &Mark) -> io::Result<()> {
            self.record("mark")
        }

        fn diagnostics(&mut self, _: &Diagnostics) -> io::Result<()> {
            self.record("diagnostics")
        }

        fn cut_answer(&mut self, _: &str, _: &StoppedAt) -> io::Result<()> {
            self.record("cut_answer")
        }

        fn state(&mut self, _: &SessionState) -> io::Result<()> {
            self.record("state")
        }
    }

    #[test]
    fn every_journal_method_forwards_the_write_and_latches_the_first_failure() {
        let mark = Mark::Before {
            path: "file".into(),
            state: naparnik_core::rewind::FileState::Absent,
        };
        let state = SessionState {
            conversation_uuid: None,
            leaf_uuid: None,
            pending_calls: Vec::new(),
            unconfirmed_calls: Vec::new(),
            preamble_due: true,
            mode: PermissionMode::Ask,
            title: None,
            extra_dirs: Vec::new(),
        };
        let methods = ["op", "event", "mark", "diagnostics", "cut_answer", "state"];
        for call in 1..=methods.len() {
            let failed = Arc::new(AtomicBool::new(false));
            let mut sink = Tracked {
                inner: FailsAt {
                    call,
                    seen: Vec::new(),
                },
                failed: Arc::clone(&failed),
            };
            let mut n = 0;
            let mut check = |result: io::Result<()>| {
                n += 1;
                assert_eq!(result.is_err(), n == call);
                assert_eq!(failed.load(Ordering::Relaxed), n >= call);
            };
            check(sink.op(&Op::NewConversation));
            check(sink.event(&Event::TurnStarted));
            check(sink.mark(&mark));
            check(sink.diagnostics(&Diagnostics::default()));
            check(sink.cut_answer("partial", &StoppedAt::default()));
            check(sink.state(&state));
            assert_eq!(sink.inner.seen, methods);
        }
    }

    fn current(path: &Path) -> Current {
        Current {
            path: Some(path.to_path_buf()),
            account: "fork-account".to_owned(),
            failed: Default::default(),
        }
    }

    #[tokio::test]
    async fn a_write_failure_rules_out_copy_export_and_fork_even_with_a_saved_answer() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let journal = current(&fork_source(dir));
        let answer = copy_text(&journal, CopyWhat::Answer).await.unwrap();
        assert_eq!(answer.0, "Ответ");
        let inner = FailsAt {
            call: 1,
            seen: Vec::new(),
        };
        let mut sink = track(inner, &journal.failed);
        assert!(sink.event(&Event::TurnStarted).is_err());
        drop(sink);
        let what = Export {
            file: "out.md",
            cwd: dir,
            project_root: dir,
        };
        let guard = PathGuard::new(dir, &[]);
        let why = text::WRITE_FAILED;
        assert!(why.contains("открыть сохранённую часть диалога"), "{why}");
        assert!(why.contains("naparnik resume ИД"), "{why}");
        assert!(why.contains("Сообщений после сбоя в ней не будет"), "{why}");
        assert_eq!(
            copy_text(&journal, CopyWhat::Answer).await.unwrap_err(),
            why
        );
        assert_eq!(copy_text(&journal, CopyWhat::Code).await.unwrap_err(), why);
        assert_eq!(export(&journal, what, &guard).await.unwrap_err(), why);
        assert!(!dir.join("out.md").exists());
        assert_eq!(fork(dir, &journal).await.unwrap_err(), why);
    }

    /// A journal with one answer of the model.
    fn journal(dir: &Path, answer: &str) -> PathBuf {
        let meta = SessionMeta::new(dir.into(), dir.into(), "http://example.com".into());
        let mut writer = JournalWriter::create(dir, &meta).unwrap();
        writer
            .event(&Event::AssistantMessage {
                uuid: "a".into(),
                text: answer.into(),
                tool_calls: Vec::new(),
                perhaps_cut: false,
            })
            .unwrap();
        writer.path().unwrap().to_path_buf()
    }

    async fn exported(dir: &Path, journal: &Path) -> (String, String) {
        let what = Export {
            file: "out.md",
            cwd: dir,
            project_root: dir,
        };
        let guard = PathGuard::new(dir, &[]);
        let said = export(&current(journal), what, &guard).await.unwrap();
        (said, std::fs::read_to_string(dir.join("out.md")).unwrap())
    }

    fn fork_source(dir: &Path) -> PathBuf {
        let path = journal(dir, "Ответ");
        JournalWriter::append(&path)
            .unwrap()
            .state(&SessionState {
                conversation_uuid: Some("shared".into()),
                leaf_uuid: Some("a".into()),
                unconfirmed_calls: Vec::new(),
                pending_calls: Vec::new(),
                preamble_due: false,
                mode: PermissionMode::Ask,
                title: None,
                extra_dirs: Vec::new(),
            })
            .unwrap();
        path
    }

    #[tokio::test]
    async fn fork_warns_when_the_backup_directory_cannot_be_opened() {
        let dir = tempfile::tempdir().unwrap();
        let path = fork_source(dir.path());
        let backups = path.with_extension(naparnik_core::rewind::BACKUPS_EXT);
        std::fs::write(&backups, "occupied").unwrap();
        let branch = fork(dir.path(), &current(&path)).await.unwrap();
        assert!(branch.note.ends_with(text::FORK_BACKUPS_UNAVAILABLE));
        let forked = read_journal(&branch.path).unwrap();
        assert_eq!(forked.meta.account, "fork-account");
        assert_eq!(std::fs::read(backups).unwrap(), b"occupied");
        assert!(branch.path.is_file());
    }

    #[tokio::test]
    async fn fork_reports_the_missing_rewind_copy_and_still_opens_the_branch() {
        use naparnik_core::rewind::BACKUPS_EXT;

        let dir = tempfile::tempdir().unwrap();
        let path = fork_source(dir.path());
        let backups = path.with_extension(BACKUPS_EXT);
        std::fs::create_dir_all(backups.join("broken")).unwrap();
        std::fs::write(backups.join("good"), "saved").unwrap();
        let branch = fork(dir.path(), &current(&path)).await.unwrap();
        assert!(branch.note.contains("для /rewind (1)"), "{}", branch.note);
        let good = branch.path.with_extension(BACKUPS_EXT).join("good");
        assert_eq!(std::fs::read(good).unwrap(), b"saved");
    }

    #[tokio::test]
    async fn code_is_copied_and_saved_as_written_with_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let path = journal(
            dir.path(),
            "```bsl\r\nСооб\u{ad}щить(\"\x1b[31mдва\u{200b}\x1b[0m\");\r\n```",
        );
        let code = "Сооб\u{ad}щить(\"два\u{200b}\");";
        let warning = |kept: &str| {
            format!(
                "В тексте есть невидимые знаки (2): U+00AD, U+200B. Они {kept} как есть. \
                 Удалены управляющие знаки и последовательности (2): U+001B."
            )
        };
        let journal = current(&path);
        let (copied, said) = copy_text(&journal, CopyWhat::Code).await.unwrap();
        assert_eq!(copied, code);
        assert_eq!(said, Some(warning("скопированы")));
        let (answer, _) = copy_text(&journal, CopyWhat::Answer).await.unwrap();
        assert_eq!(answer, format!("```bsl\n{code}\n```"));

        let (said, file) = exported(dir.path(), &path).await;
        assert!(file.contains(&format!("```bsl\n{code}\n```")), "{file:?}");
        assert!(said.starts_with(common::EXPORTED), "{said}");
        assert!(
            said.ends_with(&format!("\n{}", warning("сохранены"))),
            "{said}"
        );
    }

    #[tokio::test]
    async fn ordinary_code_and_emoji_come_without_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let answer =
            "Готово \u{2764}\u{FE0F}\n\n```bsl\nЕсли Истина Тогда\n\tВозврат;\nКонецЕсли;\n```";
        let path = journal(dir.path(), answer);
        let copied = copy_text(&current(&path), CopyWhat::Answer).await.unwrap();
        assert_eq!(copied, (answer.to_owned(), None));
        let (said, file) = exported(dir.path(), &path).await;
        assert!(file.contains(answer), "{file:?}");
        assert!(!said.contains('\n'), "{said}");
    }
}
