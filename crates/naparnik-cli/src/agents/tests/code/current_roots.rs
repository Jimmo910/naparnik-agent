#![cfg(test)]

use super::*;
use naparnik_tools::git_settings::SettingsError;
use std::fs;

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
    let saved = store::closed_of(&dir, &[]).unwrap();
    assert!(saved.writable.contains(&first) && saved.writable.contains(&now));
}
