//! Renaming a directory between a write root and a protected path. Each test runs two
//! commands with one backend, as a session does (the secrets scan is shared): the first moves a
//! parent of a protected path away (and puts a look-alike in its place), the second uses the
//! protected path at its new place. Everything lives in the test's own temp directory (a temp
//! home for the program's files).

use super::*;
use crate::config::{Dirs, SandboxSettings};
use crate::sandbox::PolicyInputs;

/// a) A directory with a secret is renamed and an empty secret file put where it was: the next
/// command must still not read the real one.
#[test]
fn a_renamed_parent_does_not_expose_a_secret_to_the_next_command() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    fs::create_dir_all(f.project.join("conf")).unwrap();
    fs::write(f.project.join("conf/.env"), SECRET).unwrap();
    let p = f.project_policy();
    let (moved, first) = run(
        &b,
        &p,
        &f.project,
        "mv conf conf2 && mkdir conf && : > conf/.env",
    );
    let (_, second) = run(&b, &p, &f.project, "cat conf2/.env");
    assert!(
        !second.contains(SECRET),
        "first ({moved}): {first}\nsecond: {second}"
    );
    assert!(!moved, "the rename went through: {first}");
    assert_eq!(
        fs::read_to_string(f.project.join("conf/.env")).unwrap(),
        SECRET
    );
}

/// a) A nested repository is moved away (an empty `.git` put where it was): the next command
/// must still not write its config.
#[test]
fn a_renamed_parent_does_not_expose_a_nested_repository() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    fs::create_dir_all(f.project.join("nested/.git")).unwrap();
    fs::write(f.project.join("nested/.git/config"), "[core]\n").unwrap();
    let p = f.project_policy();
    let (moved, first) = run(
        &b,
        &p,
        &f.project,
        "mv nested nested2 && mkdir -p nested/.git",
    );
    let (_, second) = run(
        &b,
        &p,
        &f.project,
        "printf '\\tfsmonitor = touch hacked\\n' >> nested2/.git/config",
    );
    let config = ["nested2/.git/config", "nested/.git/config"]
        .iter()
        .find_map(|rel| fs::read_to_string(f.project.join(rel)).ok())
        .unwrap();
    assert_eq!(
        config, "[core]\n",
        "first ({moved}): {first}\nsecond: {second}"
    );
    assert!(!moved, "the rename went through: {first}");
}

/// The temp home of `f` with the program's directories and key file in it, and the policy of a
/// session whose project root is that home (as `SandboxPolicy::build` makes it).
fn home_project(f: &Fixture) -> SandboxPolicy {
    let home = &f.home;
    let dirs = Dirs::from_bases(&home.join(".config"), &home.join(".local/share"));
    fs::create_dir_all(&dirs.config).unwrap();
    fs::create_dir_all(&dirs.data).unwrap();
    fs::write(dirs.default_key_file(), SECRET).unwrap();
    fs::write(dirs.user_config_file(), "# user\n").unwrap();
    SandboxPolicy::build(PolicyInputs {
        project_root: home,
        home: Some(home),
        dirs: &dirs,
        protected_files: &[dirs.default_key_file()],
        temp_dir: &f.temp,
        settings: &SandboxSettings::default(),
    })
}

/// b) The project root is the home directory: `~/.config` is renamed, then the next command
/// reads the key and appends to the program's settings at the new path.
#[test]
fn a_renamed_home_config_does_not_expose_the_program_files() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let p = home_project(&f);
    let (moved, first) = run(&b, &p, &f.home, "mv .config .c2");
    let (_, second) = run(
        &b,
        &p,
        &f.home,
        "cat .c2/naparnik/api_key; printf '[mcp_servers]\\n' >> .c2/naparnik/config.toml",
    );
    assert!(
        !second.contains(SECRET),
        "first ({moved}): {first}\nsecond: {second}"
    );
    let settings = [".c2/naparnik/config.toml", ".config/naparnik/config.toml"]
        .iter()
        .find_map(|rel| fs::read_to_string(f.home.join(rel)).ok())
        .unwrap();
    assert_eq!(settings, "# user\n", "second: {second}");
    assert!(!moved, "the rename went through: {first}");
}

/// The guards do not get in the way of ordinary work: next to a hidden secret, a read-only
/// nested repository and in the directories between them and the root, files and directories
/// are created, renamed and removed; a move from a guarded directory into another one (across
/// mount points) works through `mv` (it copies when `rename` says `EXDEV`).
#[test]
fn ordinary_work_next_to_protected_paths_still_works() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    fs::create_dir_all(f.project.join("conf/deep")).unwrap();
    fs::write(f.project.join("conf/deep/.env"), SECRET).unwrap();
    fs::create_dir_all(f.project.join("nested/.git")).unwrap();
    let script = "set -e
        cd conf
        echo a > a.txt && mv a.txt b.txt && rm b.txt
        mkdir d && echo x > d/x && mv d d2 && rm -r d2
        cd deep
        echo a > a.txt && mv a.txt b.txt && mkdir e && mv e e2 && rmdir e2
        mv b.txt ../../moved.txt
        cd ../..
        mkdir n2 && mv n2 nested/n3 && rmdir nested/n3
        mkdir -p w/x && mv w w2 && rm -r w2
        mv moved.txt conf/back.txt && rm conf/back.txt
        echo ok";
    let (ok, out) = run(&b, &f.project_policy(), &f.project, script);
    assert!(ok && out.ends_with("ok\n"), "{out}");
    for gone in [
        "conf/b.txt",
        "conf/d2",
        "conf/deep/b.txt",
        "moved.txt",
        "w2",
        "n2",
    ] {
        assert!(!f.project.join(gone).exists(), "{gone}");
    }
    assert_eq!(
        fs::read_to_string(f.project.join("conf/deep/.env")).unwrap(),
        SECRET
    );
    let (ok, out) = run(&b, &f.project_policy(), &f.project, "rm -r conf");
    assert!(
        !ok,
        "a directory with a hidden secret in it was removed: {out}"
    );
}

/// A `.git` that is a symlink (to a repository elsewhere in the project) cannot be replaced
/// by a repository of the command's own (whose config would name programs for the user's next
/// git): the sandbox refuses the command, saying which link it is.
#[test]
fn a_symlinked_git_is_not_replaced() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    fs::create_dir_all(f.project.join("store/repo.git")).unwrap();
    fs::write(f.project.join("store/repo.git/config"), "[core]\n").unwrap();
    fs::create_dir_all(f.project.join("linked")).unwrap();
    let link = f.project.join("linked/.git");
    std::os::unix::fs::symlink("../store/repo.git", &link).unwrap();
    let script = "rm linked/.git && mkdir linked/.git && \
                  printf '[core]\\n\\tfsmonitor = touch hacked\\n' > linked/.git/config";
    let argv: Vec<String> = ["sh", "-c", script].map(str::to_owned).to_vec();
    if let Ok(wrapped) = b.wrap(&f.project_policy(), &argv) {
        let out = Command::new(&wrapped[0])
            .args(&wrapped[1..])
            .current_dir(&f.project)
            .output()
            .unwrap();
        let replaced = !fs::symlink_metadata(&link).unwrap().is_symlink();
        assert!(!replaced, "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert_eq!(
        b.wrap(&f.project_policy(), &argv),
        Err(SandboxError::GitSymlink(link))
    );
}
