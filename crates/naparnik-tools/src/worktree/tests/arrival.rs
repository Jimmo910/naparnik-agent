#![cfg(test)]
//! Every edit arrives, or there is an error that names the file.
use super::{Error, Path, Repo, apply, finish, fs, git, remove};
use std::time::{Duration, SystemTime};

/// Overwrites the tracked file "other" with `data` of the same length so that Git can tell it only
/// by the content: file and index have one time, as when all is written in one tick of the clock.
/// The tick is long ago, so a copy of the index made now is of another one.
fn edit_in_the_tick_of_the_index(root: &Path, data: &str) {
    let tick = SystemTime::now() - Duration::from_secs(60);
    let set_time = |path: &Path| {
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(tick).unwrap();
    };
    // Nobody can set the time of the last change of the attributes.
    git(root, &["config", "core.trustctime", "false"]);
    let file = root.join("other");
    assert_eq!(fs::metadata(&file).unwrap().len(), data.len() as u64);
    set_time(&file);
    git(root, &["add", "other"]);
    fs::write(&file, data).unwrap();
    set_time(&file);
    let index = git(root, &["rev-parse", "--git-path", "index"]);
    set_time(&root.join(String::from_utf8(index).unwrap().trim_end()));
}

#[tokio::test]
async fn an_agents_edit_in_the_tick_of_the_index_reaches_the_project() {
    let repo = Repo::new();
    let wt = repo.create().await;
    edit_in_the_tick_of_the_index(wt.root(), "modified\n");
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    assert_eq!(patch.files.len(), 1);
    apply(&repo.root, &patch.bytes, &repo.token).await.unwrap();
    assert_eq!(fs::read(repo.root.join("other")).unwrap(), b"modified\n");
}

#[tokio::test]
async fn a_users_edit_in_the_tick_of_the_index_reaches_the_copy() {
    let repo = Repo::new();
    edit_in_the_tick_of_the_index(&repo.root, "modified\n");
    let before = repo.snapshot();
    let wt = repo.create().await;
    assert_eq!(fs::read(wt.root().join("other")).unwrap(), b"modified\n");
    remove(&wt, &repo.token).await.unwrap();
    assert_eq!(repo.snapshot(), before);
}

/// With this setting Git takes every file it has checked out for unchanged.
#[tokio::test]
async fn an_edit_arrives_when_the_repository_ignores_file_times() {
    let repo = Repo::new();
    git(&repo.root, &["config", "core.ignoreStat", "true"]);
    let wt = repo.create().await;
    fs::write(wt.root().join("other"), "a longer text\n").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    assert_eq!(patch.files.len(), 1);
}

#[tokio::test]
async fn one_part_of_a_file_that_does_not_fit_stops_the_whole_patch() {
    let repo = Repo::new();
    let file = repo.root.join("other");
    let middle = "1\n2\n3\n4\n5\n6\n7\n8\n";
    fs::write(&file, format!("start\n{middle}end\n")).unwrap();
    let wt = repo.create().await;
    let edited = format!("agent\n{middle}agent\n");
    fs::write(wt.root().join("other"), edited).unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    fs::write(&file, format!("start\n{middle}user\n")).unwrap();
    let before = repo.snapshot();
    let applied = apply(&repo.root, &patch.bytes, &repo.token).await;
    assert!(matches!(applied, Err(Error::Conflict(why)) if why.contains("other")));
    assert_eq!(repo.snapshot(), before);
}

/// `git apply` only warns about a file it cannot delete, and ends with success.
#[cfg(unix)]
#[tokio::test]
async fn a_file_that_cannot_be_deleted_is_an_error() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    let wt = repo.create().await;
    fs::remove_file(wt.root().join("src dir/code")).unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    let dir = repo.root.join("src dir");
    let allow = |mode| fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    allow(0o555);
    let applied = apply(&repo.root, &patch.bytes, &repo.token).await;
    allow(0o755);
    assert!(dir.join("code").exists());
    let error = applied.unwrap_err().to_string();
    assert!(error.contains("src dir/code"), "{error}");
}
