#![cfg(test)]
//! New by-products of tools are left out of the patch and counted; the project's own files and
//! rules hold.
use super::{Error, Patch, Path, Repo, apply, finish, fs, git, remove};

/// A project without `.gitignore`, and without the rules of whoever runs the test.
fn without_rules() -> Repo {
    let repo = Repo::new();
    git(&repo.root, &["config", "core.excludesFile", "/dev/null"]);
    git(&repo.root, &["rm", "-q", ".gitignore"]);
    git(&repo.root, &["commit", "-qm", "no rules"]);
    repo
}

fn write(root: &Path, files: &[&str]) {
    for file in files {
        let path = root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "agent\n").unwrap();
    }
}

/// The patch of an agent that wrote `files` in its copy, and committed them or not.
async fn patch_of(repo: &Repo, files: &[&str], committed: bool) -> Patch {
    let wt = repo.create().await;
    write(wt.root(), files);
    if committed {
        git(wt.root(), &["add", "-A"]);
        git(wt.root(), &["commit", "-qm", "agent"]);
    }
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    patch
}

fn paths(patch: &Patch) -> Vec<&str> {
    patch.files.iter().map(|f| f.path.as_str()).collect()
}

#[tokio::test]
async fn a_move_with_an_edit_to_an_ignored_file_keeps_the_copy() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let moved = wt.root().join("other.skip");
    fs::rename(wt.root().join("other"), &moved).unwrap();
    fs::write(&moved, "original\nedit\n").unwrap();
    let before = git(wt.root(), &["status", "--porcelain"]);
    let result = finish(&wt, &repo.token).await;
    assert!(matches!(result, Err(Error::Stranded(files)) if files == "other.skip"));
    assert_eq!(fs::read(moved).unwrap(), b"original\nedit\n");
    assert_eq!(git(wt.root(), &["status", "--porcelain"]), before);
}

#[tokio::test]
async fn a_deletion_with_unrelated_ignored_files_still_makes_a_patch() {
    let repo = Repo::new();
    fs::write(repo.root.join(".gitignore"), "*.skip\ntarget/\n").unwrap();
    let wt = repo.create().await;
    let root = wt.root();
    fs::remove_file(root.join("delete")).unwrap();
    write(root, &["build.skip", "target/CACHEDIR.TAG"]);
    fs::write(root.join("target/output"), "gone\n").unwrap();
    fs::rename(root.join("old"), root.join("new")).unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["delete", "new", "old"]);
    assert!(patch.litter.is_empty());
    assert_eq!(git(root, &["diff", "--cached"]), b"");
}

#[tokio::test]
async fn an_ignored_file_over_the_limit_is_named_and_never_staged_in_the_patch() {
    let repo = Repo::new();
    let wt = repo.create().await;
    fs::remove_file(wt.root().join("delete")).unwrap();
    let file = fs::File::create(wt.root().join("large.skip")).unwrap();
    file.set_len(64 * 1024 * 1024).unwrap();
    drop(file);
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["delete"]);
    assert_eq!(patch.litter.files, 1);
    assert_eq!(patch.litter.places, ["large.skip"]);
}

#[tokio::test]
async fn by_products_stay_out_of_the_patch_and_are_counted() {
    let repo = without_rules();
    let files = [
        "other",
        "__pycache__/x.pyc",
        "src dir/__pycache__/y.pyc",
        "src dir/__pycache__/z.pyc",
        "src dir/loose.pyc",
        "src dir/.DS_Store",
        "web/node_modules/a/__pycache__/b.pyc",
        "web/node_modules/a/index.js",
        ".pytest_cache/v/lastfailed",
        ".mypy_cache/a.json",
        ".ruff_cache/a",
        "target/CACHEDIR.TAG",
        "target/debug/program",
    ];
    for committed in [false, true] {
        let patch = patch_of(&repo, &files, committed).await;
        assert_eq!(paths(&patch), ["other"]);
        assert_eq!(patch.litter.files, files.len() - 1);
        let mut places = patch.litter.places.clone();
        places.sort();
        let expected = [
            ".mypy_cache/",
            ".pytest_cache/",
            ".ruff_cache/",
            "__pycache__/",
            "src dir/.DS_Store",
            "src dir/__pycache__/",
            "src dir/loose.pyc",
            "target/",
            "web/node_modules/",
        ];
        assert_eq!(places, expected);
        apply(&repo.root, &patch.bytes, &repo.token).await.unwrap();
        assert_eq!(git(&repo.root, &["status", "--porcelain"]), b" M other\n");
        git(&repo.root, &["checkout", "-q", "other"]);
    }
}

#[tokio::test]
async fn only_by_products_make_no_patch() {
    let repo = without_rules();
    let patch = patch_of(&repo, &["__pycache__/x.pyc"], false).await;
    assert!(patch.files.is_empty() && patch.bytes.is_empty());
    assert_eq!(patch.litter.places, ["__pycache__/"]);
}

#[tokio::test]
async fn files_with_similar_names_arrive() {
    let repo = without_rules();
    let files = ["node_modules.md", "src/target/a.rs", "target/notes", "x.py"];
    let patch = patch_of(&repo, &files, false).await;
    assert_eq!(paths(&patch), files);
    assert!(patch.litter.is_empty(), "{:?}", patch.litter);
}

#[tokio::test]
async fn a_tracked_file_with_the_name_of_a_by_product_arrives() {
    let repo = without_rules();
    let tracked = ["__pycache__/old.pyc", "data.pyc"];
    write(&repo.root, &tracked);
    git(&repo.root, &["add", "-A"]);
    git(&repo.root, &["commit", "-qm", "tracked"]);
    let wt = repo.create().await;
    fs::write(wt.root().join("data.pyc"), "changed\n").unwrap();
    fs::remove_file(wt.root().join("__pycache__/old.pyc")).unwrap();
    write(wt.root(), &["__pycache__/new.pyc"]);
    let patch = finish(&wt, &repo.token).await.unwrap();
    remove(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), tracked);
    assert_eq!(patch.litter.files, 1);
    apply(&repo.root, &patch.bytes, &repo.token).await.unwrap();
    let data = fs::read(repo.root.join("data.pyc")).unwrap();
    assert_eq!(data, b"changed\n");
    assert!(!repo.root.join("__pycache__/old.pyc").exists());
}

#[tokio::test]
async fn the_rules_of_the_project_come_first() {
    let repo = without_rules();
    let rules = "!keep.pyc\n!vendor/node_modules/\n.mypy_cache/\n";
    fs::write(repo.root.join(".gitignore"), rules).unwrap();
    git(&repo.root, &["add", ".gitignore"]);
    git(&repo.root, &["commit", "-qm", "rules"]);
    let wanted = [
        ":odd/keep.pyc",
        "__pycache__/keep.pyc",
        "keep.pyc",
        "vendor/node_modules/a/index.js",
    ];
    let left_out = [":odd/__pycache__/x.pyc", "node_modules/a/index.js", "x.pyc"];
    // Windows allows no colon in a name.
    let here = |file: &&str| cfg!(unix) || !file.starts_with(':');
    let wanted: Vec<&str> = wanted.into_iter().filter(here).collect();
    let left_out: Vec<&str> = left_out.into_iter().filter(here).collect();
    // An ignored file is no news.
    let files = [&wanted[..], &left_out[..], &[".mypy_cache/a.json"]].concat();
    let patch = patch_of(&repo, &files, false).await;
    assert_eq!(paths(&patch), wanted);
    assert_eq!(patch.litter.files, left_out.len());
    let places = &patch.litter.places;
    assert!(places.ends_with(&["node_modules/".to_owned(), "x.pyc".to_owned()]));
}
