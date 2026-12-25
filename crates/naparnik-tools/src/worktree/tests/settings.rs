#![cfg(test)]
//! Real process environment without mutating other tests' settings.
use super::{CancellationToken, Closed, Command, Error, PathBuf, ProgramError, Repo, Result};
use super::{apply, create, finish, fs, git, remove};
use crate::git_program::NAME;
use crate::git_settings::SettingsError;
use tempfile::TempDir;

fn child(name: &str, home: &TempDir, path: &std::ffi::OsStr) {
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("worktree::tests::settings::{name}")])
        .env("NAPARNIK_TEST_GIT_HOME", home.path())
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env("PATH", path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout} {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The entries after the last reset alone would exceed the limit for command-line settings.
fn other_directories() -> String {
    (0..300)
        .map(|i| format!("directory = ~/other-project-{i}\n"))
        .collect()
}

#[tokio::test]
async fn a_long_list_of_safe_directories_allows_a_copy() {
    if std::env::var_os("NAPARNIK_TEST_GIT_HOME").is_none() {
        let home = tempfile::tempdir().unwrap();
        // The verifying listing would refuse the user's filter if it still saw this file.
        let config = format!(
            "[filter \"own\"]\nclean = cat\n[safe]\n{}",
            other_directories()
        );
        fs::write(home.path().join(".gitconfig"), config).unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let name = "a_long_list_of_safe_directories_allows_a_copy";
        return child(name, &home, &path);
    }
    let repo = Repo::new();
    let wt = repo.create().await;
    assert_eq!(fs::read(wt.root().join("old")).unwrap(), b"rename\n");
    remove(&wt, &repo.token).await.unwrap();
}

/// Ask the same Git directly and through the copy's discovery commands. Only this Git sees
/// a different owner, so the test needs no changes to file ownership or the process environment.
#[cfg(unix)]
async fn check_ownership(reset: bool) {
    let repo = Repo::new();
    let home = tempfile::tempdir().unwrap();
    let wrapper = home.path().join("git");
    naparnik_testkit::write_executable(
        &wrapper,
        "#!/bin/sh\nexport HOME=\"${0%/*}\"\nunset XDG_CONFIG_HOME\n\
         export GIT_TEST_ASSUME_DIFFERENT_OWNER=1 GIT_CONFIG_NOSYSTEM=1\nexec git \"$@\"\n",
    )
    .unwrap();
    let root = repo.root.canonicalize().unwrap();
    let clear = if reset { "directory =\n" } else { "" };
    let config = format!(
        "[safe]\ndirectory = {}\n{clear}{}",
        root.display(),
        other_directories()
    );
    fs::write(home.path().join(".gitconfig"), config).unwrap();
    git(&root, &["config", "safe.directory", "*"]);
    let direct = Command::new(wrapper)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .current_dir(&root)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .unwrap();
    assert_eq!(direct.status.success(), !reset, "{direct:?}");
    let path = home.path().to_str().unwrap();
    let program = git::program_on(path, &root, &Closed::default()).unwrap();
    let opened = git::Git::open(&program, &root, &repo.token).await;
    if direct.status.success() {
        assert_eq!(opened.unwrap().root.canonicalize().unwrap(), root);
    } else {
        let result = opened.map(|_| ());
        let is_named = matches!(&result, Err(Error::Untrusted(it)) if *it == root);
        assert!(is_named, "{result:?}");
    }
}

/// Git repeats the path of a `.git` file. Whatever is written there, this is not a repository.
#[tokio::test]
async fn a_git_file_that_leads_nowhere_is_no_repository() {
    let repo = Repo::empty();
    let own = repo.root.canonicalize().unwrap();
    let own = naparnik_core::permissions::shown_root(&own);
    let setting = "git config --global --add safe.directory other";
    for path in [
        format!("/none/{setting}"),
        format!("/none\n\n\t{setting}"),
        format!("/none\nfatal: detected dubious ownership in repository at '{own}'\n\n\t{setting}"),
    ] {
        fs::write(repo.root.join(".git"), format!("gitdir: {path}\n")).unwrap();
        let made = create(&repo.root, &repo.parent, &repo.token).await;
        let refused = made.unwrap_err();
        assert!(matches!(refused, Error::NotRepository), "{refused:?}");
        assert!(!refused.to_string().contains("safe.directory"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_matching_safe_directory_still_counts_in_a_long_list() {
    check_ownership(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_empty_safe_directory_resets_trust_before_a_long_list() {
    check_ownership(true).await;
}

#[tokio::test]
async fn global_crlf_and_excludes_survive_isolation() {
    if std::env::var_os("NAPARNIK_TEST_GIT_HOME").is_none() {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir(home.path().join("git")).unwrap();

        fs::write(home.path().join("ignore"), "*.private\n").unwrap();
        fs::write(home.path().join("attrs"), "old text eol=lf\n").unwrap();
        for excludes in ["excludesFile = ~/ignore", ""] {
            let pattern = if excludes.is_empty() {
                "*.private"
            } else {
                "*.other"
            };
            fs::write(home.path().join("git/ignore"), pattern).unwrap();
            fs::write(
                home.path().join(".gitconfig"),
                format!("[core]\n autocrlf = true\n safecrlf = true\n attributesFile = ~/attrs\n {excludes}\n"),
            ).unwrap();
            child(
                "global_crlf_and_excludes_survive_isolation",
                &home,
                &std::env::var_os("PATH").unwrap(),
            );
        }
        return;
    }
    for dirty in [false, true] {
        round_trip(dirty).await;
    }
}

/// `~` in an include is the home directory, and `%(prefix)` the one of Git itself.
#[tokio::test]
async fn an_included_file_in_the_home_directory_is_looked_at() {
    const FILE: &str = "~/shared.cfg";
    let Some(home) = std::env::var_os("NAPARNIK_TEST_GIT_HOME") else {
        let home = tempfile::tempdir().unwrap();
        let path = std::env::var_os("PATH").unwrap();
        let name = "an_included_file_in_the_home_directory_is_looked_at";
        return child(name, &home, &path);
    };
    let home = PathBuf::from(home);
    let repo = Repo::new();
    let is_refused = |result: Result<()>, expected: &SettingsError| {
        let refused = matches!(&result, Err(Error::Settings(error)) if error == expected);
        assert!(refused, "{result:?}");
    };
    git(&repo.root, &["config", "include.path", FILE]);
    fs::write(home.join("shared.cfg"), "[core]\n\tabbrev = 12\n").unwrap();
    remove(&repo.create().await, &repo.token).await.unwrap();
    let closed = Closed {
        writable: vec![home.clone()],
        ..Closed::default()
    };
    let made = crate::worktree::create(&repo.root, &repo.parent, &closed, &repo.token).await;
    is_refused(made.map(|_| ()), &SettingsError::Include(FILE.to_owned()));
    fs::write(home.join("shared.cfg"), "[filter \"own\"]\n\tclean = cat\n").unwrap();
    let made = create(&repo.root, &repo.parent, &repo.token).await;
    let expected = SettingsError::Filter("filter.own".to_owned());
    is_refused(made.map(|_| ()), &expected);

    let file = "%(prefix)/none/shared.cfg";
    git(&repo.root, &["config", "include.path", file]);
    remove(&repo.create().await, &repo.token).await.unwrap();
}

async fn round_trip(dirty: bool) {
    let repo = Repo::new();
    let r = &repo.root;
    let token = &repo.token;
    git(r, &["config", "--unset", "core.autocrlf"]);
    fs::write(r.join("user.private"), b"ignored").unwrap();
    fs::write(r.join("other"), b"original\r\n").unwrap();
    git(r, &["-c", "core.autocrlf=true", "add", "other"]);
    let initial = if dirty { "dirty\r\n" } else { "original\r\n" };
    if dirty {
        fs::write(r.join("other"), initial).unwrap();
    }
    let before = repo.snapshot();
    let wt = repo.create().await;
    assert_eq!(
        wt.base() != String::from_utf8_lossy(&before.head).trim(),
        dirty
    );
    assert_eq!(wt.untracked_count, 0);
    assert_eq!(
        fs::read(wt.root().join("other")).unwrap(),
        initial.as_bytes()
    );
    assert_eq!(fs::read(wt.root().join("old")).unwrap(), b"rename\n");
    fs::write(wt.root().join("agent.private"), "ignored").unwrap();
    fs::write(wt.root().join("other"), b"updated\r\n").unwrap();
    let patch = finish(&wt, token).await.unwrap();
    assert_eq!(patch.files.len(), 1);
    assert_eq!(patch.files[0].path, "other");
    fs::write(wt.root().join("unsafe.txt"), b"invalid LF\n").unwrap();
    assert!(
        matches!(finish(&wt,token).await, Err(crate::worktree::Error::Git(msg)) if msg.contains("CRLF"))
    );
    remove(&wt, token).await.unwrap();
    assert_eq!(repo.snapshot(), before);
    apply(r, &patch.bytes, token).await.unwrap();
    let after = repo.snapshot();
    let mut expected = before;
    if !expected.status.starts_with(b" M other\0") {
        expected.status.splice(0..0, b" M other\0".iter().copied());
    }
    expected
        .files
        .iter_mut()
        .find(|(p, _)| p.ends_with("other"))
        .unwrap()
        .1 = b"updated\r\n".to_vec();
    assert_eq!(after, expected);
}

/// Puts a program into `dir` that has the name of Git and creates `mark`, and gives its path. On
/// Windows it is no program: there it only has the name.
fn plant(dir: &std::path::Path, mark: &std::path::Path) -> PathBuf {
    let program = dir.join(NAME);
    fs::write(&program, format!("#!/bin/sh\ntouch '{}'\n", mark.display())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    }
    program.canonicalize().unwrap()
}

/// A Git that appears in a directory of `PATH` in the project after the copy was made is not taken for
/// the copy either, and none is taken from a directory that commands may write.
#[tokio::test]
async fn no_git_of_the_project_or_of_the_commands_is_started() {
    let Some(home) = std::env::var_os("NAPARNIK_TEST_GIT_HOME") else {
        let home = tempfile::tempdir().unwrap();
        let mut dirs = vec![home.path().join("project/tools"), home.path().join("bin")];
        dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap()));
        let path = std::env::join_paths(dirs).unwrap();
        let name = "no_git_of_the_project_or_of_the_commands_is_started";
        return child(name, &home, &path);
    };
    let home = PathBuf::from(home);
    let (root, parent, mark) = (home.join("project"), home.join("copies"), home.join("ran"));
    let (tools, bin) = (root.join("tools"), home.join("bin"));
    for dir in [&tools, &parent, &bin] {
        fs::create_dir_all(dir).unwrap();
    }
    git(&root, &["init", "-q"]);
    fs::write(root.join("file"), "x\n").unwrap();
    git(&root, &["add", "."]);
    let user = ["-c", "user.name=T", "-c", "user.email=t@example.invalid"];
    git(&root, &[&user[..], &["commit", "-qm", "base"]].concat());
    let token = CancellationToken::new();
    let wt = create(&root, &parent, &token).await.unwrap();

    let planted = plant(&tools, &mark);
    let in_project = |result: Result<()>| {
        let refused =
            matches!(&result, Err(Error::Program(ProgramError::InProject(it))) if *it == planted);
        assert!(refused, "{result:?}");
    };
    in_project(finish(&wt, &token).await.map(|_| ()));
    in_project(apply(&root, b"", &token).await);
    in_project(create(&root, &parent, &token).await.map(|_| ()));
    in_project(remove(&wt, &token).await);
    fs::remove_file(&planted).unwrap();

    let planted = plant(&bin, &mark);
    let closed = Closed {
        writable: vec![bin],
        ..Closed::default()
    };
    let made = crate::worktree::create(&root, &parent, &closed, &token).await;
    let refused =
        matches!(&made, Err(Error::Program(ProgramError::Writable(it))) if *it == planted);
    assert!(refused, "{made:?}");
    assert!(!mark.exists());
    // The program does run when nothing speaks against its place.
    #[cfg(unix)]
    {
        assert!(create(&root, &parent, &token).await.is_err());
        assert!(mark.exists());
    }
    fs::remove_file(&planted).unwrap();
    remove(&wt, &token).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn interrupted_add_leaves_no_lock() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    if std::env::var_os("NAPARNIK_TEST_GIT_HOME").is_none() {
        let home = tempfile::tempdir().unwrap();
        let wrapper = home.path().join("git");
        fs::write(
            &wrapper,
            r#"#!/bin/sh
PATH=${PATH#*:}
export PATH
HOME=$(dirname "$0")
case " $* " in
  *" worktree add "*)
    git "$@" || exit 2
    if test -f "$HOME/fail"; then exit 1; fi
    echo ready > "$HOME/ready"
    exec sleep 20 ;;
  *) exec git "$@" ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(wrapper, fs::Permissions::from_mode(0o700)).unwrap();
        let paths = std::env::var_os("PATH").unwrap();
        let path = std::env::join_paths(
            std::iter::once(home.path().to_owned()).chain(std::env::split_paths(&paths)),
        )
        .unwrap();
        return child("interrupted_add_leaves_no_lock", &home, &path);
    }
    let repo = Repo::new();
    let before = repo.snapshot();
    let home = std::path::PathBuf::from(std::env::var_os("NAPARNIK_TEST_GIT_HOME").unwrap());
    let cancel = CancellationToken::new();
    let stop = async {
        while !home.join("ready").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(create(&repo.root, &repo.parent, &cancel), stop)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(crate::worktree::Error::Cancelled)));
    fs::write(home.join("fail"), b"").unwrap();
    assert!(create(&repo.root, &repo.parent, &repo.token).await.is_err());
    let list = git(&repo.root, &["worktree", "list", "--porcelain", "-z"]);
    assert!(!String::from_utf8_lossy(&list).contains("locked naparnik-"));
    assert_eq!(fs::read_dir(&repo.parent).unwrap().count(), 0);
    assert_eq!(repo.snapshot(), before);
}
