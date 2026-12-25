#![cfg(test)]
//! Copies whose repository has no record of them any more: only the record of the program tells
//! whether they may go.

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
