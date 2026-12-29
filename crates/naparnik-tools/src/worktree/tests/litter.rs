#![cfg(test)]
//! New by-products of tools are left out of the patch and counted; the project's own files and
//! rules hold.
use super::{Patch, Path, Repo, apply, finish, fs, git, remove};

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

fn kept_move(patch: &Patch, root: &Path, from: &str, to: &str) {
    assert_eq!(patch.ignored.kept.as_deref(), Some(root));
    assert_eq!(patch.ignored.moves, [(from.to_owned(), to.to_owned())]);
    assert!(paths(patch).contains(&from));
    assert!(!paths(patch).contains(&to));
}

#[tokio::test]
async fn a_move_with_an_edit_to_an_ignored_file_keeps_the_copy() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let moved = wt.root().join("other.skip");
    fs::rename(wt.root().join("other"), &moved).unwrap();
    fs::write(&moved, "original\nedit\n").unwrap();
    let before = git(wt.root(), &["status", "--porcelain"]);
    let patch = finish(&wt, &repo.token).await.unwrap();
    kept_move(&patch, wt.root(), "other", "other.skip");
    assert_eq!(fs::read(moved).unwrap(), b"original\nedit\n");
    assert_eq!(git(wt.root(), &["status", "--porcelain"]), before);
}

#[tokio::test]
async fn deleting_a_source_beside_compiled_output_keeps_the_patch_and_the_copy() {
    let repo = Repo::new();
    fs::write(repo.root.join(".gitignore"), "dist/\n").unwrap();
    fs::create_dir(repo.root.join("src")).unwrap();
    let body = "    const total = price * count;\n    return Math.round(total * 100) / 100;\n}\n";
    let source = format!("function cost(price: number, count: number) {{\n{body}");
    let built = format!("function cost(price, count) {{\n{body}");
    fs::write(repo.root.join("src/util.ts"), source).unwrap();
    git(&repo.root, &["add", "src/util.ts", ".gitignore"]);
    git(&repo.root, &["commit", "-qm", "source"]);
    let wt = repo.create().await;
    let root = wt.root();
    fs::create_dir(root.join("dist")).unwrap();
    fs::write(root.join("dist/util.js"), &built).unwrap();
    fs::remove_file(root.join("src/util.ts")).unwrap();
    fs::write(root.join("other"), "edited\n").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    kept_move(&patch, root, "src/util.ts", "dist/util.js");
    assert_eq!(paths(&patch), ["other", "src/util.ts"]);
    apply(&repo.root, &patch.bytes, &repo.token).await.unwrap();
    assert!(!repo.root.join("src/util.ts").exists());
    assert!(!repo.root.join("dist/util.js").exists());
    assert_eq!(fs::read(repo.root.join("other")).unwrap(), b"edited\n");
    assert_eq!(
        fs::read_to_string(root.join("dist/util.js")).unwrap(),
        built
    );
}

#[tokio::test]
async fn a_rewritten_ignored_file_survives_even_without_a_rename_match() {
    for text in ["rewritten\n", "a much longer replacement\n", "x"] {
        let repo = Repo::new();
        let wt = repo.create().await;
        let root = wt.root();
        fs::rename(root.join("other"), root.join("notes.skip")).unwrap();
        fs::write(root.join("notes.skip"), text).unwrap();
        let patch = finish(&wt, &repo.token).await.unwrap();
        assert_eq!(paths(&patch), ["other"]);
        assert!(patch.ignored.moves.is_empty());
        assert_eq!(patch.ignored.unchecked, ["notes.skip"]);
        assert_eq!(patch.ignored.kept.as_deref(), Some(root));
        assert_eq!(fs::read_to_string(root.join("notes.skip")).unwrap(), text);
    }
}

#[tokio::test]
async fn cache_and_environment_markers_skip_only_the_ignored_move_check() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let root = wt.root();
    fs::remove_file(root.join("other")).unwrap();
    for (dir, tag) in [
        ("out.skip/cache", "CACHEDIR.TAG"),
        ("env.skip", "pyvenv.cfg"),
    ] {
        let dir = root.join(dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(tag), "").unwrap();
        fs::write(dir.join("generated"), "original\nextra\n").unwrap();
        fs::write(dir.join("exact"), "original\n").unwrap();
    }
    let wanted = ["cache/CACHEDIR.TAG", "cache/data", "env/pyvenv.cfg"];
    write(root, &wanted);
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), [wanted[0], wanted[1], wanted[2], "other"]);
    assert_eq!(patch.ignored.kept.as_deref(), Some(root));
    assert_eq!(patch.ignored.unchecked, ["env.skip/", "out.skip/"]);
    assert!(patch.ignored.copies.is_empty());
    assert!(patch.litter.is_empty());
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
async fn an_oversized_unrelated_file_does_not_spend_the_budget() {
    let repo = Repo::new();
    let wt = repo.create().await;
    fs::remove_file(wt.root().join("delete")).unwrap();
    let file = fs::File::create(wt.root().join("large.skip")).unwrap();
    file.set_len(64 * 1024 * 1024).unwrap();
    drop(file);
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["delete"]);
    assert!(patch.litter.is_empty());
    assert_eq!(patch.ignored.unchecked, ["large.skip"]);
    assert_eq!(patch.ignored.kept.as_deref(), Some(wt.root()));
}

#[tokio::test]
async fn a_build_copy_does_not_prevent_a_deletion_or_hide_an_edited_move() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let root = wt.root();
    fs::create_dir(root.join("build.skip")).unwrap();
    fs::rename(root.join("other"), root.join("build.skip/other")).unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["other"]);
    assert_eq!(patch.ignored.copies, ["build.skip/other"]);
    assert_eq!(patch.ignored.kept.as_deref(), Some(root));
    assert!(patch.ignored.unchecked.is_empty());
    fs::write(root.join("notes.skip"), "original\nedit\n").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    kept_move(&patch, root, "other", "notes.skip");
    assert_eq!(patch.ignored.copies, ["build.skip/other"]);
}

#[tokio::test]
async fn deleting_an_empty_file_beside_an_empty_log_makes_a_patch() {
    let repo = Repo::new();
    fs::write(repo.root.join("delete"), "").unwrap();
    let wt = repo.create().await;
    fs::remove_file(wt.root().join("delete")).unwrap();
    fs::write(wt.root().join("log.skip"), "").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["delete"]);
    assert_eq!(patch.ignored.copies, ["log.skip"]);
    apply(&repo.root, &patch.bytes, &repo.token).await.unwrap();
    assert!(!repo.root.join("delete").exists());
}

#[tokio::test]
async fn a_rename_in_the_patch_wins_over_a_closer_ignored_match() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let root = wt.root();
    fs::rename(root.join("other"), root.join("build.skip")).unwrap();
    fs::write(root.join("renamed"), "original\nchanged\n").unwrap();
    fs::write(root.join("closer.skip"), "original\nx\n").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["other", "renamed"]);
    assert_eq!(patch.ignored.copies, ["build.skip"]);
    assert!(patch.ignored.kept.is_none());
    apply(&repo.root, &patch.bytes, &repo.token).await.unwrap();
    assert_eq!(
        fs::read(repo.root.join("renamed")).unwrap(),
        b"original\nchanged\n"
    );
}

#[tokio::test]
async fn the_limit_counts_only_possible_matches_and_groups_unchecked_paths() {
    let repo = Repo::new();
    let wt = repo.create().await;
    let root = wt.root();
    fs::remove_file(root.join("other")).unwrap();
    fs::create_dir(root.join("build.skip")).unwrap();
    let fill = |data: &str| {
        for i in 0..300 {
            fs::write(root.join(format!("build.skip/{i}")), data).unwrap();
        }
    };
    fill("x");
    fs::write(root.join("notes.skip"), "original\nedit\n").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    kept_move(&patch, root, "other", "notes.skip");
    assert_eq!(patch.ignored.unchecked, ["build.skip/"]);
    fill("unrelated\n");
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["other"]);
    assert!(patch.litter.is_empty());
    assert_eq!(patch.ignored.unchecked, ["build.skip/", "notes.skip"]);
}

#[cfg(unix)]
#[tokio::test]
async fn unreadable_ignored_paths_do_not_cost_the_deletion_patch() {
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new();
    for directory in [false, true] {
        let wt = repo.create().await;
        let root = wt.root();
        fs::remove_file(root.join("other")).unwrap();
        let path = root.join("private.skip");
        if directory {
            write(root, &["private.skip/note"]);
        } else {
            write(root, &["private.skip"]);
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
        let denied = if directory {
            fs::read_dir(&path).is_err()
        } else {
            fs::read(&path).is_err()
        };
        let result = finish(&wt, &repo.token).await;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let patch = result.unwrap();
        assert_eq!(paths(&patch), ["other"]);
        assert!(!patch.bytes.is_empty() && patch.litter.is_empty());
        if denied {
            let place = if directory {
                "private.skip/"
            } else {
                "private.skip"
            };
            assert_eq!(patch.ignored.unchecked, [place]);
        }
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_non_utf8_ignored_name_does_not_stop_the_other_checks() {
    use std::os::unix::ffi::OsStrExt;

    let repo = Repo::new();
    let wt = repo.create().await;
    let root = wt.root();
    fs::remove_file(root.join("other")).unwrap();
    let odd = std::ffi::OsStr::from_bytes(b"odd-\xff.skip");
    fs::write(root.join(odd), "agent\n").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    assert_eq!(paths(&patch), ["other"]);
    assert_eq!(patch.ignored.unchecked.len(), 1);
    fs::write(root.join("notes.skip"), "original\nedit\n").unwrap();
    let patch = finish(&wt, &repo.token).await.unwrap();
    kept_move(&patch, root, "other", "notes.skip");
    assert_eq!(patch.ignored.unchecked.len(), 1);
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
