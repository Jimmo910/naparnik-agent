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
    };
    let top = tmp.join("proj").canonicalize().unwrap();
    store_at(tmp, SESSION).save(&patch, false, &top).unwrap()
}

fn apply_turn() -> Reply {
    calls(vec![apply("p1", "agent-1")])
}

async fn interrupted() -> (Session, tokio::sync::OwnedMutexGuard<()>) {
    let tmp = repository();
    saved(tmp.path());
    let fake = Fake::new(vec![(PARENT, vec![say("Готов."), apply_turn()])]);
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
    session.op(Op::Interrupt);
    assert_eq!(session.turn().await.last(), Some(&Event::TurnInterrupted));
    (session, hold)
}

#[tokio::test]
async fn an_interrupted_apply_reports_the_failure_before_settling() {
    let (mut session, hold) = interrupted().await;
    // Make git refuse the patch when the task resumes.
    fs::write(session.root().join("src/a.rs"), "mine\n").unwrap();
    {
        let mut settled = std::pin::pin!(session.agents.settled());
        tokio::select! {
            biased;
            () = &mut settled => panic!("the patch is still running"),
            () = std::future::ready(()) => {}
        }
        drop(hold);
        tokio::time::timeout(WAIT, settled).await.unwrap();
    }
    session
        .until(|e| {
            matches!(e, Event::Warning { message }
                if message.contains("конфликт") && message.contains("src/a.rs"))
        })
        .await;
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
        .until(|e| {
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
    assert!(warnings.iter().any(|w| w.contains(&path)));
    sweep(&data).await;
    assert!(patch.patch.exists());
}
