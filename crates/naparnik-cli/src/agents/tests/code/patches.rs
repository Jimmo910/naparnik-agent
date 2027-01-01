//! An interrupted caller, damaged patch files and sessions without accessible journals.

#![cfg(test)]

use std::fs;

use naparnik_tools::worktree::{Change, Patch};

use super::*;

const FIRST: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n\
                     @@ -1,2 +1,2 @@\n one\n-two\n+patched\n";
const SECOND: &str = "diff --git a/new b/new\nnew file mode 100644\n--- /dev/null\n+++ b/new\n\
                      @@ -0,0 +1 @@\n+new\n";

fn store_at(tmp: &Path, id: &str) -> store::Store {
    let root = tmp.join("proj");
    let sandbox = Arc::new(CommandSandbox::off());
    store::Store::new(&tmp.join("data"), id, &root, &root, sandbox)
}

fn saved(tmp: &Path) -> store::Record {
    fs::create_dir_all(agents_dir(tmp)).unwrap();
    let patch = Patch {
        bytes: format!("{FIRST}{SECOND}").into_bytes(),
        files: ["src/a.rs", "new"]
            .map(|path| Change {
                path: path.into(),
                added: None,
                removed: None,
            })
            .into(),
        submodules: Vec::new(),
        litter: Default::default(),
        ignored: Default::default(),
    };
    let top = tmp.join("proj").canonicalize().unwrap();
    store_at(tmp, SESSION).save(&patch, false, &top).unwrap()
}

#[tokio::test]
async fn finish_during_the_budget_request_keeps_the_answer_and_the_full_patch() {
    let report = "Добавил файл. Проверки не запускал.";
    let work = calls(vec![write("w1", "src/new.rs", "new\n")]);
    let agent = vec![work, say(report), say("Лишний ответ.")];
    let mut fake = one_coder(agent, vec![say("Итог.")]);
    let started = Arc::new(tokio::sync::Notify::new());
    // The parent's input, the agent's task and the result of its write.
    fake.stall_budget_after = Some((3, Arc::clone(&started)));
    let mut session = Session::start_in(repository(), fake, &Options::default());
    tokio::time::timeout(GIT_WAIT, started.notified())
        .await
        .unwrap();
    session.op(Op::FinishAgents);
    let events = session.turn_git().await;
    assert!(matches!(events.last(), Some(Event::TurnCompleted { .. })));
    let progress = progress_of(&events, "c1");
    assert!(progress.iter().any(|line| line == text::FINISHING));
    assert_eq!(session.fake.sent("task-1").len(), 2);
    let result = result(&session);
    let text = text_of(&result);
    assert_eq!(result.status, ToolStatus::Ok, "{text}");
    assert!(text.contains("Status: done\n"), "{text}");
    assert!(text.ends_with(report), "{text}");
    let record = store_at(session.tmp.path(), SESSION)
        .load("agent-1")
        .unwrap();
    assert!(!record.partial);
    session.no_copies().await;
}

#[tokio::test]
async fn a_blank_answer_leaves_a_partial_patch_only_after_an_early_finish() {
    for early in [false, true] {
        let edit = write("w1", "src/new.rs", "new\n");
        let work = Reply::Say("Добавляю файл.".into(), vec![edit]);
        let mut fake = one_coder(vec![work, say(""), say("")], vec![say("Итог.")]);
        let started = Arc::new(tokio::sync::Notify::new());
        if early {
            fake.stall_budget_after = Some((3, Arc::clone(&started)));
        }
        let mut session = Session::start_in(repository(), fake, &Options::default());
        if early {
            tokio::time::timeout(GIT_WAIT, started.notified())
                .await
                .unwrap();
            session.op(Op::FinishAgents);
        }
        let events = session.turn_git().await;
        let result = result(&session);
        let text = text_of(&result);
        assert_eq!(result.status, ToolStatus::Ok);
        assert!(text.contains("without a final answer"), "{text}");
        assert!(text.ends_with("Добавляю файл."), "{text}");
        assert!(!events.iter().any(|e| matches!(e, Event::Notice { message }
            if message.contains("частичный патч"))));
        let record = store_at(session.tmp.path(), SESSION)
            .load("agent-1")
            .unwrap();
        assert_eq!(record.partial, early);
        session.no_copies().await;
    }
}

fn apply_turn() -> Reply {
    calls(vec![apply("p1", "agent-1")])
}

async fn applying(
    stalled_close: Option<Arc<tokio::sync::Notify>>,
) -> (Session, tokio::sync::OwnedMutexGuard<()>) {
    let tmp = repository();
    saved(tmp.path());
    let replies = vec![say("Готов."), apply_turn(), say("Итог.")];
    let mut fake = Fake::new(vec![(PARENT, replies)]);
    fake.stalled_close = stalled_close;
    let mut session = Session::start_in(tmp, fake, &Options::default());
    session.turn().await;
    let patches = Arc::clone(&session.agents.1);
    let hold = Arc::clone(&patches.pause).lock_owned().await;
    session.op(Op::UserInput {
        text: format!("{PARENT}: применяй"),
    });
    tokio::time::timeout(WAIT, patches.started.notified())
        .await
        .unwrap();
    (session, hold)
}

async fn interrupted() -> (Session, tokio::sync::OwnedMutexGuard<()>) {
    let (mut session, hold) = applying(None).await;
    session.op(Op::Interrupt);
    let events = session.turn().await;
    assert_eq!(events.last(), Some(&Event::TurnInterrupted));
    let mut before_rejection = events
        .iter()
        .take_while(|e| !matches!(e, Event::ToolCallFinished { .. }));
    assert!(
        before_rejection.any(|e| matches!(e, Event::Notice { message }
        if message.contains("git ещё работает с патчем"))),
        "{events:?}"
    );
    (session, hold)
}

#[tokio::test]
async fn a_partial_patch_is_a_warning_even_if_the_tool_returned_before_exit() {
    let (mut session, hold) = applying(None).await;
    session.agents.1.simulate_partial();
    drop(hold);
    // The engine accepted the result, but the screen stopped taking events.
    tokio::time::timeout(WAIT, async {
        while session.fake.sent(PARENT).len() < 3 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let answer = session.fake.results(PARENT, 1).remove(0);
    assert_eq!(answer.status, ToolStatus::Error);
    assert!(text_of(&answer).contains("only a part of the patch was applied"));
    let mut err = Vec::new();
    crate::session::shutdown::finish_on_exit(
        &mut session.engine,
        &session.agents,
        &Default::default(),
        &mut err,
        || (),
    )
    .await;
    let printed = String::from_utf8(err).unwrap();
    assert_eq!(printed.matches("применён не полностью").count(), 1);
    assert!(printed.contains("agent-1") && printed.contains("src/a.rs"));
    let record = store_at(session.tmp.path(), SESSION)
        .load("agent-1")
        .unwrap();
    assert!(!record.applied);
}

#[tokio::test]
async fn a_slow_server_cannot_hold_the_patch_warning_past_exit() {
    let started = Arc::new(tokio::sync::Notify::new());
    let (mut session, hold) = applying(Some(Arc::clone(&started))).await;
    session.agents.1.simulate_partial();
    session.op(Op::Interrupt);
    tokio::time::timeout(WAIT, started.notified())
        .await
        .unwrap();
    drop(hold);
    // The interrupted call has delivered its result before shutdown takes the lock.
    session.agents.1.wait_for_delivery().await;
    let mut err = Vec::new();
    crate::session::shutdown::finish_on_exit(
        &mut session.engine,
        &session.agents,
        &Default::default(),
        &mut err,
        || (),
    )
    .await;
    let printed = String::from_utf8(err).unwrap();
    assert!(printed.contains("agent-1"), "{printed}");
    assert_eq!(
        printed.matches("применён не полностью").count(),
        1,
        "{printed}"
    );
    assert!(!printed.contains(text::PATCH_RUNNING), "{printed}");
    assert!(!session.engine.task.is_finished());
    session.engine.task.await.unwrap();
}

#[derive(Default)]
struct ExitLog {
    bytes: std::cell::RefCell<Vec<u8>>,
    flushed: tokio::sync::Notify,
}

impl std::io::Write for &ExitLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.flushed.notify_one();
        Ok(())
    }
}

#[tokio::test]
async fn quitting_during_apply_prints_the_result_after_replay_without_a_stale_notice() {
    use std::io::Write as _;

    let (mut session, hold) = applying(None).await;
    let err = ExitLog::default();
    let background = Default::default();
    let close = crate::session::shutdown::finish_on_exit(
        &mut session.engine,
        &session.agents,
        &background,
        &err,
        || {
            assert!(String::from_utf8_lossy(&err.bytes.borrow()).contains(text::WAIT_FOR_PATCH));
            writeln!(&err, "last transcript line").unwrap();
        },
    );
    let release = async {
        tokio::time::timeout(WAIT, err.flushed.notified())
            .await
            .unwrap();
        drop(hold);
    };
    tokio::join!(close, release);
    let printed = String::from_utf8(err.bytes.into_inner()).unwrap();
    assert!(!printed.contains(text::PATCH_RUNNING), "{printed}");
    let (_, tail) = printed.split_once("last transcript line\n").unwrap();
    assert!(tail.contains("патч agent-1 применён"), "{printed}");
}

#[tokio::test]
async fn exit_prints_an_unread_outcome_once() {
    let (mut session, hold) = interrupted().await;
    drop(hold);
    // Git has finished while the line dialogue is still at its prompt.
    tokio::time::timeout(GIT_WAIT, async {
        while session.engine.events.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut err = Vec::new();
    crate::session::shutdown::finish_on_exit(
        &mut session.engine,
        &session.agents,
        &Default::default(),
        &mut err,
        || (),
    )
    .await;
    let printed = String::from_utf8(err).unwrap();
    assert_eq!(
        printed.matches("патч agent-1 применён").count(),
        1,
        "{printed}"
    );
}

#[tokio::test]
async fn switching_waits_for_git_and_keeps_the_warning_after_engine_shutdown() {
    let (mut session, hold) = interrupted().await;
    fs::write(session.root().join("src/a.rs"), "mine\n").unwrap();
    let mut messages = Vec::new();
    let (sent, waiting) = tokio::sync::oneshot::channel();
    let mut sent = Some(sent);
    let show = |event: &Event| {
        if let Event::Notice { message } = event {
            assert!(message.contains("дождитесь результата"));
            sent.take().unwrap().send(()).unwrap();
        }
        if let Event::Warning { message } = event {
            messages.push(message.clone());
        }
    };
    let release = async {
        tokio::time::timeout(WAIT, waiting).await.unwrap().unwrap();
        drop(hold);
    };
    let background = Default::default();
    let leave = crate::session::shutdown::finish(
        &mut session.engine,
        &session.agents,
        &background,
        show,
        || (),
    );
    tokio::join!(leave, release);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("agent-1"));
    assert!(messages[0].contains("конфликт"));
    assert_eq!(session.file("src/a.rs"), "mine\n");
    assert!(!session.root().join("new").exists());
}

#[tokio::test]
async fn shutdown_does_not_overtake_a_partial_patch_warning() {
    let mut session = Session::start(
        Fake::new(vec![(PARENT, vec![say("Готов.")])]),
        &Options::default(),
    );
    session.turn().await;
    let message = text::partly_applied("src/a.rs");
    session
        .engine
        .tool_events
        .send(Event::Warning { message })
        .unwrap();
    // Both queues are ready before the engine can run again.
    let mut err = Vec::new();
    crate::session::shutdown::finish_on_exit(
        &mut session.engine,
        &session.agents,
        &Default::default(),
        &mut err,
        || (),
    )
    .await;
    let printed = String::from_utf8(err).unwrap();
    assert_eq!(
        printed.matches("применён не полностью").count(),
        1,
        "{printed}"
    );
    assert!(printed.contains("src/a.rs"));
}

#[tokio::test]
async fn an_interrupted_apply_reports_the_failure_before_settling() {
    let (session, hold) = interrupted().await;
    // Make git refuse the patch when the task resumes.
    fs::write(session.root().join("src/a.rs"), "mine\n").unwrap();
    {
        let mut settled = std::pin::pin!(session.agents.settled(|_| {}));
        tokio::select! {
            biased;
            _ = &mut settled => panic!("the patch is still running"),
            () = std::future::ready(()) => {}
        }
        drop(hold);
        let late = tokio::time::timeout(GIT_WAIT, settled).await.unwrap();
        assert!(matches!(late, Some(Event::Warning { message })
            if message.contains("конфликт") && message.contains("src/a.rs")));
    }
    assert!(session.engine.events.is_empty());
    assert_eq!(session.file("src/a.rs"), "mine\n");
    assert!(!session.root().join("new").exists());
}

#[tokio::test]
async fn an_interrupted_apply_reports_success_and_replaces_the_record() {
    let (mut session, hold) = interrupted().await;
    let path = agents_dir(session.tmp.path()).join("agent-1.json");
    let original = session.tmp.path().join("previous.json");
    fs::hard_link(&path, &original).unwrap();
    let before = fs::read(&original).unwrap();
    drop(hold);
    session
        .until_git(|e| {
            matches!(e, Event::Notice { message }
                if message.contains("патч agent-1 применён") && message.contains("src/a.rs, new"))
        })
        .await;
    assert_eq!(session.file("src/a.rs"), "one\npatched\n");
    assert_eq!(session.file("new"), "new\n");
    assert_eq!(fs::read(original).unwrap(), before);
    let record = store_at(session.tmp.path(), SESSION)
        .load("agent-1")
        .unwrap();
    assert!(record.applied);
    let (bytes, hash) = record.integrity.unwrap();
    assert_eq!(bytes, (FIRST.len() + SECOND.len()) as u64);
    assert_eq!(hash.len(), 64);
}

#[tokio::test]
async fn a_damaged_patch_is_neither_written_nor_marked_as_applied() {
    let changed = format!("{FIRST}{SECOND}").replace("+patched", "+another");
    for (old, bytes) in [
        (false, ""),
        (false, FIRST),
        (false, changed.as_str()),
        (true, ""),
    ] {
        let tmp = repository();
        let record = saved(tmp.path());
        if old {
            let old = json!({
                "partial": false, "applied": false, "top": record.top, "files": record.files
            });
            fs::write(record.patch.with_extension("json"), old.to_string()).unwrap();
        }
        fs::write(&record.patch, bytes).unwrap();
        let before = snapshot(&tmp.path().join("proj"));
        let fake = Fake::new(vec![(PARENT, vec![apply_turn(), say("Итог.")])]);
        let mut session = Session::start_in(tmp, fake, &Options::default());
        let events = session.turn().await;
        let answer = result(&session);
        assert_eq!(answer.status, ToolStatus::Error, "{answer:?}");
        assert!(text_of(&answer).contains("damaged"), "{answer:?}");
        assert!(events.iter().any(|event| matches!(event,
            Event::ToolCallFinished { output_preview, .. } if output_preview.contains("повреждён")
        )));
        assert_eq!(snapshot(&session.root()), before);
        let store = store_at(session.tmp.path(), SESSION);
        assert!(!store.load("agent-1").unwrap().applied);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_inaccessible_journal_does_not_cost_the_patch() {
    use std::os::unix::fs::PermissionsExt as _;

    let tmp = repository();
    let root = tmp.path().join("proj");
    let data = tmp.path().join("data");
    let meta = SessionMeta::new(root.clone(), root, "https://example.invalid".into());
    drop(JournalWriter::create(&data, &meta).unwrap());
    let id = &meta.session_id;
    let dir = dir_of(&data, id);
    fs::create_dir_all(&dir).unwrap();
    let patch = dir.join("agent-1.patch");
    fs::write(&patch, FIRST).unwrap();
    let journal = journal_path(&data, id).unwrap();
    let month = journal.parent().unwrap();
    let original = fs::metadata(month).unwrap().permissions();
    fs::set_permissions(month, fs::Permissions::from_mode(0o000)).unwrap();
    if journal.try_exists().is_ok() {
        // A privileged user can still reach the journal.
        fs::set_permissions(month, original).unwrap();
        return;
    }
    sweep(&data).await;
    fs::set_permissions(month, original).unwrap();
    assert_eq!(fs::read_to_string(patch).unwrap(), FIRST);
}

#[tokio::test]
async fn a_session_that_never_had_a_journal_keeps_its_unapplied_patch() {
    let tmp = repository();
    let data = tmp.path().join("data");
    let store = store_at(tmp.path(), SESSION);
    let copy = store.copy().await.unwrap();
    fs::write(copy.root().join("new"), "saved\n").unwrap();
    let made = store.finish(&copy).await.unwrap();
    let patch = store.save(&made, false, &tmp.path().join("proj")).unwrap();
    store.release(&copy).await.unwrap();
    store.remove(&copy).await.unwrap();
    drop(store);
    let dir = agents_dir(tmp.path());
    drop(locked(&dir).await);
    let warnings = sweep(&data).await;
    assert_eq!(fs::read(&patch.patch).unwrap(), made.bytes);
    let path = dir.display().to_string();
    assert!(
        warnings
            .iter()
            .any(|w| w.contains(&path) && w.contains("git apply") && w.contains("удалить"))
    );
    assert!(sweep(&data).await.is_empty());
    assert!(patch.patch.exists());
}

#[tokio::test]
async fn a_returning_journal_clears_the_mark_and_known_deletion_expires_patches() {
    let tmp = repository();
    let data = tmp.path().join("data");
    let dir = agents_dir(tmp.path());
    let mark = dir.join("no-journal");
    let told = dir.join("patches-told");
    let patch = saved(tmp.path()).patch;
    fs::write(&mark, "").unwrap();
    fs::write(&told, "").unwrap();
    let journal = journal_path(&data, SESSION).unwrap();
    fs::create_dir_all(journal.parent().unwrap()).unwrap();
    fs::write(&journal, "").unwrap();
    let store = store_at(tmp.path(), SESSION);
    let copy = store.copy().await.unwrap();
    assert!(!mark.exists());
    assert!(!told.exists());
    assert!(patch.exists());
    store.discard(&copy).await;
    drop(store);

    // Even a stale mark cannot override a confirmed deletion.
    fs::write(&mark, "").unwrap();
    fs::remove_file(journal).unwrap();
    drop(locked(&dir).await);
    sweep_session(&data, SESSION, &[]).await;
    assert!(!patch.exists());
}
