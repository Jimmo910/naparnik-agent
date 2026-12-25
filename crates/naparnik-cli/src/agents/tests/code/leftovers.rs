#![cfg(test)]
//! When an agent's copy may go and what the user learns when it stays.

use super::*;

/// A copy of [`repository`] whose session has ended, with the file `work` in it.
struct Left {
    tmp: tempfile::TempDir,
    /// Of the session.
    dir: PathBuf,
    copy: PathBuf,
}

impl Left {
    /// `is_saved`: the work of the agent is in a patch.
    async fn new(is_saved: bool) -> Self {
        let tmp = repository();
        let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
        let off = Arc::new(CommandSandbox::off());
        let store = store::Store::new(&data, SESSION, &root, &root, off);
        let tree = store.copy().await.unwrap();
        let copy = tree.root().to_owned();
        std::fs::write(copy.join("work"), "work\n").unwrap();
        if is_saved {
            store.release(&tree).await.unwrap();
        }
        let dir = agents_dir(tmp.path());
        Self { tmp, dir, copy }
    }

    /// What Git does before it reports that it could not remove all of the directory.
    fn forget_registration(&self) {
        let all = self.tmp.path().join("proj/.git/worktrees");
        std::fs::remove_dir_all(all.join(self.copy.file_name().unwrap())).unwrap();
    }

    fn move_project(&self) {
        let moved = self.tmp.path().join("moved");
        std::fs::rename(self.tmp.path().join("proj"), moved).unwrap();
    }

    fn has_work(&self) -> bool {
        std::fs::read(self.copy.join("work")).is_ok_and(|work| work == b"work\n")
    }

    fn is_one_warning(&self, warnings: &[String]) -> bool {
        warnings.len() == 1 && warnings[0].contains(&self.copy.display().to_string())
    }
}

#[tokio::test]
async fn a_ready_copy_stays_when_git_names_another_directory() {
    for has_pointer in [true, false] {
        let left = Left::new(true).await;
        let project = left.tmp.path().join("proj");
        let entry = project
            .join(".git/worktrees")
            .join(left.copy.file_name().unwrap());
        let other = left.tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let pointer = left.copy.join(".git");
        let target = other.join(".git");
        std::fs::copy(&pointer, &target).unwrap();
        if !has_pointer {
            std::fs::rename(pointer, left.tmp.path().join("aside")).unwrap();
        }
        let name = target.display().to_string();
        std::fs::write(entry.join("gitdir"), &name).unwrap();

        let warnings = sweep_once(&left.dir, true).await;
        assert!(left.is_one_warning(&warnings), "{warnings:?}");
        assert!(
            warnings[0].contains("не удалось подтвердить"),
            "{warnings:?}"
        );
        assert!(warnings[0].contains(&project.display().to_string()));
        assert!(left.has_work() && left.copy.with_extension("ready").is_file());
        assert!(target.is_file() && entry.join("locked").is_file());
        assert_eq!(std::fs::read_to_string(entry.join("gitdir")).unwrap(), name);
    }
}

#[tokio::test]
async fn discarding_a_copy_before_work_removes_it_and_its_records() {
    let tmp = repository();
    let (root, data) = (tmp.path().join("proj"), tmp.path().join("data"));
    let off = Arc::new(CommandSandbox::off());
    let store = store::Store::new(&data, SESSION, &root, &root, off);
    let tree = store.copy().await.unwrap();
    let entry = root.join(".git/worktrees").join(tree.id());
    assert!(entry.is_dir() && tree.root().with_extension("unsaved").is_file());
    store.discard(&tree).await;
    assert!(!tree.root().exists() && !entry.exists());
    assert!(!tree.root().with_extension("unsaved").exists());
    assert!(!tree.root().with_extension("ready").exists());
}

#[tokio::test]
async fn failure_to_mark_a_saved_copy_keeps_it_and_explains_why() {
    let (mut session, gate, copy) = paused_after_write().await;
    std::fs::create_dir(copy.with_extension("ready")).unwrap();
    gate.add_permits(1);
    let events = session.turn().await;
    let project = session.root().display().to_string();
    let path = copy.display().to_string();
    assert!(
        events.iter().any(|event| matches!(event,
            Event::Warning { message } if message.contains("не смог отметить копию")
                && message.contains(&path) && message.contains(&project)
                && message.contains("git worktree remove")
        )),
        "{events:?}"
    );
    assert!(
        agents_dir(session.tmp.path())
            .join("agent-1.patch")
            .is_file()
    );
    assert!(copy.with_extension("unsaved").is_file());
    assert_eq!(std::fs::read(copy.join("src/new.rs")).unwrap(), b"work\n");
}

#[tokio::test]
async fn a_stopped_agent_reports_the_project_when_the_patch_fails() {
    let (mut session, _gate, copy) = paused_after_write().await;
    git(&session.root(), &["config", "filter.mark.clean", "cat"]);
    session.op(Op::Interrupt);
    let events = session
        .until(|event| {
            matches!(event,
                Event::Warning { message } if message.contains("патч не сохранён")
            )
        })
        .await;
    let Some(Event::Warning { message }) = events.last() else {
        panic!("{events:?}");
    };
    assert!(
        message.contains(&session.root().display().to_string()),
        "{message}"
    );
    assert!(message.contains(&copy.display().to_string()), "{message}");
}

#[tokio::test]
async fn a_missing_project_is_reported_to_the_user_and_model() {
    let (mut session, gate, copy) = paused_after_write().await;
    let project = session.root();
    std::fs::rename(&project, session.tmp.path().join("moved")).unwrap();
    gate.add_permits(1);
    let events = session.turn().await;
    let result = result(&session);
    let model = text_of(&result);
    let path = project.display().to_string();
    assert!(
        model.contains(&path) && model.contains("unavailable"),
        "{model}"
    );
    assert!(
        events.iter().any(|event| matches!(event,
            Event::ToolCallFinished { output_preview, .. }
                if output_preview.contains(&path) && output_preview.contains("недоступен")
        )),
        "{events:?}"
    );
    assert!(copy.is_dir());
}

#[tokio::test]
async fn an_old_copy_without_a_project_path_says_so() {
    let left = Left::new(false).await;
    std::fs::rename(left.dir.join("project"), left.tmp.path().join("aside")).unwrap();
    let warnings = sweep_once(&left.dir, false).await;
    assert!(left.is_one_warning(&warnings), "{warnings:?}");
    assert!(
        warnings[0].contains("Путь к проекту неизвестен"),
        "{warnings:?}"
    );
    assert!(left.has_work());
}

#[tokio::test]
async fn a_saved_copy_goes_after_git_has_dropped_its_registration() {
    for has_pointer in [true, false] {
        let left = Left::new(true).await;
        left.forget_registration();
        if !has_pointer {
            std::fs::remove_file(left.copy.join(".git")).unwrap();
        }
        let warnings = sweep_once(&left.dir, false).await;
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!left.copy.exists());
        assert!(!left.copy.with_extension("ready").exists());
        sweep_once(&left.dir, true).await;
        assert!(!left.dir.exists());
    }
}

#[tokio::test]
async fn a_saved_copy_of_a_project_that_is_gone_goes_with_the_session() {
    let left = Left::new(true).await;
    left.move_project();
    let warnings = sweep_once(&left.dir, false).await;
    assert!(left.is_one_warning(&warnings), "{warnings:?}");
    assert!(warnings[0].contains("недоступен"), "{warnings:?}");
    assert!(sweep_once(&left.dir, false).await.is_empty());
    assert!(left.has_work());
    let warnings = sweep_once(&left.dir, true).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!left.dir.exists());
}

#[tokio::test]
async fn a_record_without_its_copy_does_not_keep_the_session() {
    let left = Left::new(true).await;
    let path = left.copy.to_str().unwrap();
    let remove = ["worktree", "remove", "--force", "--force", path];
    git(&left.tmp.path().join("proj"), &remove);
    assert!(left.copy.with_extension("ready").exists());
    let warnings = sweep_once(&left.dir, true).await;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!left.dir.exists());
}

/// Something else is in the place of the copy.
#[tokio::test]
async fn a_failed_removal_is_reported_once() {
    let left = Left::new(true).await;
    left.forget_registration();
    std::fs::rename(&left.copy, left.tmp.path().join("aside")).unwrap();
    std::fs::write(&left.copy, "file\n").unwrap();
    let warnings = sweep_once(&left.dir, true).await;
    assert!(left.is_one_warning(&warnings), "{warnings:?}");
    assert!(sweep_once(&left.dir, true).await.is_empty());
    assert_eq!(std::fs::read(&left.copy).unwrap(), b"file\n");
}

#[tokio::test]
async fn unsaved_work_stays_without_a_registration_and_without_a_project() {
    for is_moved in [false, true] {
        let left = Left::new(false).await;
        if is_moved {
            left.move_project();
        } else {
            left.forget_registration();
        }
        let warnings = sweep_once(&left.dir, true).await;
        assert!(left.is_one_warning(&warnings), "{warnings:?}");
        assert!(sweep_once(&left.dir, true).await.is_empty());
        assert!(left.has_work());
    }
}
