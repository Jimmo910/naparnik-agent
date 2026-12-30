#![cfg(test)]

use super::*;
use naparnik_core::sandbox::{
    Availability, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy,
};
use naparnik_tools::command::SystemProbeRunner;
use naparnik_tools::git_settings::SettingsError;
use std::fs;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

#[derive(Debug)]
struct Grants {
    started: mpsc::Sender<()>,
    finish: Mutex<mpsc::Receiver<()>>,
}

impl SandboxBackend for Grants {
    fn name(&self) -> &'static str {
        "grants"
    }

    fn probe(&self, _: &dyn ProbeRunner) -> Availability {
        Availability::Available
    }

    fn wrap(&self, _: &SandboxPolicy, argv: &[String]) -> Result<Vec<String>, SandboxError> {
        Ok(argv.to_vec())
    }

    fn policy_changed(&self, _: &SandboxPolicy) -> Result<(), SandboxError> {
        self.started.send(()).unwrap();
        self.finish
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(20))
            .unwrap();
        Ok(())
    }
}

#[tokio::test]
async fn finishing_a_copy_waits_for_the_directory_grant() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let shared = tempfile::tempdir().unwrap();
    let file = include(&root, shared.path());
    let (started, wait) = mpsc::channel();
    let (done, finish) = mpsc::channel();
    let backend = Grants {
        started,
        finish: Mutex::new(finish),
    };
    let sandbox = Arc::new(CommandSandbox::new(
        SandboxMode::Auto,
        SandboxPolicy::default(),
        Arc::new(backend),
        &SystemProbeRunner,
    ));
    let store = store::Store::new(&data, SESSION, &root, &root, Arc::clone(&sandbox));
    let copy = store.copy().await.unwrap();
    let dir = shared.path().to_owned();
    let grant = tokio::task::spawn_blocking(move || sandbox.add_root(&dir, None));
    wait.recv_timeout(Duration::from_secs(20)).unwrap();
    let mut check = std::pin::pin!(store.finish(&copy));
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut check)
            .await
            .is_err()
    );
    done.send(()).unwrap();
    grant.await.unwrap().unwrap();
    assert!(matches!(
        check.await,
        Err(Error::Settings(SettingsError::Include(path))) if path == file
    ));
}

fn include(project: &Path, dir: &Path) -> String {
    let file = dir.join("shared.cfg");
    fs::write(&file, "[core]\n\tabbrev = 12\n").unwrap();
    let name = file.to_str().unwrap();
    git(project, &["config", "include.path", name]);
    name.to_owned()
}

/// A different lock reason keeps cleanup without Git from removing the copy.
/// This lets the caller see the refusal from Git's settings check.
fn keep(project: &Path, id: &str) {
    let entry = project.join(".git/worktrees").join(id);
    fs::write(entry.join("locked"), "keep\n").unwrap();
}

#[tokio::test]
async fn finish_and_removal_use_the_roots_opened_after_creation() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let shared = tempfile::tempdir().unwrap();
    let file = include(&root, shared.path());
    let sandbox = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, SESSION, &root, &root, Arc::clone(&sandbox));
    let control = store.copy().await.unwrap();
    store.finish(&control).await.unwrap();
    store.release(&control).await.unwrap();
    store.remove(&control).await.unwrap();

    let copy = store.copy().await.unwrap();
    let ready = store.copy().await.unwrap();
    store.release(&ready).await.unwrap();
    keep(&root, ready.id());
    sandbox.add_root(shared.path(), None).unwrap();
    let removed = store.remove(&ready).await;
    let finished = store.finish(&copy).await.map(|_| ());
    for result in [finished, removed] {
        assert!(
            matches!(&result, Err(Error::Settings(SettingsError::Include(path))) if path == &file),
            "{result:?}"
        );
    }
    assert!(copy.root().exists() && ready.root().exists());
}

#[tokio::test]
async fn a_sweep_joins_the_new_roots_to_the_saved_ones() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    // A sweep always counts the system temp directory as writable.
    let shared = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let file = include(&root, shared.path());
    let meta = SessionMeta::new(root.clone(), root.clone(), "https://example.invalid".into());
    drop(JournalWriter::create(&data, &meta).unwrap());
    let sandbox = Arc::new(CommandSandbox::off());
    let first = tmp.path().join("first");
    sandbox.add_root(&first, None).unwrap();
    let store = store::Store::new(&data, &meta.session_id, &root, &root, sandbox);
    let copy = store.copy().await.unwrap();
    store.release(&copy).await.unwrap();
    keep(&root, copy.id());
    drop(store);

    let dir = store::dir_of(&data, &meta.session_id);
    let control = sweep_once(&dir, false).await;
    assert_eq!(control.len(), 1, "{control:?}");
    assert!(control[0].contains("не удалось подтвердить"), "{control:?}");
    fs::rename(
        copy.root().with_extension("kept"),
        dir.join("first-warning"),
    )
    .unwrap();

    let now = shared.path().to_owned();
    let (sender, events) = tokio::sync::mpsc::unbounded_channel();
    let lock = locked(&dir).await;
    let roots = std::slice::from_ref(&now);
    store::sweep_locked(dir.clone(), false, lock, Some(&sender), roots).await;
    let messages = warnings(events);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("(include)") && messages[0].contains(&file),
        "{messages:?}"
    );
    // Only the session itself adds to its list.
    let saved = store::closed_of(&dir, &[]).unwrap();
    assert_eq!(saved.earlier, [first]);
}

/// A session goes on without a directory it had open: the checks can tell it from those open now.
#[tokio::test]
async fn a_saved_directory_stays_apart_from_those_open_now() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let [before, now] = ["before", "now"].map(|name| tmp.path().join(name));
    let store = |opened: &Path| {
        let sandbox = Arc::new(CommandSandbox::off());
        sandbox.add_root(opened, None).unwrap();
        store::Store::new(&data, SESSION, &root, &root, sandbox)
    };
    let first = store(&before);
    first.discard(&first.copy().await.unwrap()).await;
    drop(first);
    let second = store(&now);
    second.discard(&second.copy().await.unwrap()).await;
    let closed = store::closed_of(&agents_dir(tmp.path()), &[]).unwrap();
    assert_eq!(closed.earlier, [before, now.clone()]);
    assert_eq!(closed.writable, [std::env::temp_dir()]);
    assert_eq!(second.closed().await.unwrap().writable, [now]);
}

/// Breaks the saved list of the session with the directory `dir`; its path.
fn break_list(dir: &Path) -> String {
    let list = dir.join("writable");
    fs::write(&list, "[\"cut").unwrap();
    list.display().to_string()
}

#[tokio::test]
async fn a_broken_list_stops_git_keeps_the_work_and_is_named() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let off = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, SESSION, &root, &root, off);
    let copy = store.copy().await.unwrap();
    fs::write(copy.root().join("work"), "work\n").unwrap();
    let list = break_list(&agents_dir(tmp.path()));
    let looked = store.obstacle().await.map_or(Ok(()), Err);
    let copied = store.copy().await.map(|_| ());
    let finished = store.finish(&copy).await.map(|_| ());
    for result in [looked, copied, finished] {
        let error = result.unwrap_err();
        assert!(matches!(error, Error::Roots { .. }), "{error:?}");
        let shown = tool::no_copy(&error);
        assert!(shown.text.ends_with(&list), "{shown:?}");
        let screen = shown.display.unwrap();
        assert!(screen.ends_with(&format!("Файл: {list}")), "{screen}");
        assert!(screen.contains("начните новый сеанс"), "{screen}");
    }
    drop(store);
    let warnings = sweep_once(&agents_dir(tmp.path()), true).await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(fs::read(copy.root().join("work")).unwrap(), b"work\n");
}

/// Git is not started, and what it has registered is checked without it.
#[tokio::test]
async fn a_finished_copy_goes_although_the_list_is_broken() {
    for is_deleted in [false, true] {
        let tmp = repository();
        let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
        let off = Arc::new(CommandSandbox::off());
        let store = store::Store::new(&data, SESSION, &root, &root, off);
        let [copy, other] = [store.copy().await.unwrap(), store.copy().await.unwrap()];
        for tree in [&copy, &other] {
            store.release(tree).await.unwrap();
        }
        drop(store);
        keep(&root, other.id());
        let dir = agents_dir(tmp.path());
        let list = break_list(&dir);
        let warnings = sweep_once(&dir, is_deleted).await;
        assert!(!copy.root().exists());
        assert!(other.root().exists());
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert_eq!(warnings[0].contains(&list), !is_deleted, "{warnings:?}");
        let registered = git(&root, &["worktree", "list", "--porcelain"]);
        assert!(!registered.contains(copy.id()), "{registered}");
    }
}
