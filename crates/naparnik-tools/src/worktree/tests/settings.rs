#![cfg(test)]
//! Real process environment without mutating other tests' settings.
use super::{Command, Repo, apply, finish, fs, git, remove};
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

#[cfg(unix)]
#[tokio::test]
async fn interrupted_add_leaves_no_lock() {
    use crate::worktree::create;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;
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
