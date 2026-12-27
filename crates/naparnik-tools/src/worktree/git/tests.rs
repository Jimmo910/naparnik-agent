//! A script stands for Git. On Windows it starts a child, like the `git.exe` of `cmd`.

use std::fs;
use std::path::Path;
use std::time::Duration;

use naparnik_testkit::{running_pid, wait_until_gone};

use super::*;

fn on_ci() -> bool {
    std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
}

/// [`Git`] in `dir` with `script` for its program.
fn scripted<'a>(dir: &Path, script: &str, cancel: &'a CancellationToken) -> Git<'a> {
    let path = dir.join("git.cmd");
    #[cfg(windows)]
    fs::write(&path, script).unwrap();
    #[cfg(unix)]
    naparnik_testkit::write_executable(&path, script).unwrap();
    let program = Program {
        path,
        closed: Vec::new(),
        projects: Vec::new(),
        given: Closed::default(),
    };
    Git {
        root: dir.to_owned(),
        index: None,
        timeout: Duration::from_secs(60),
        program,
        settings: None,
        dirs: None,
        cancel,
    }
}

const SLOW_GIT: &str = if cfg!(windows) {
    "@powershell.exe -NoProfile -NonInteractive -Command \"Start-Sleep 10\"\r\n"
} else {
    "#!/bin/sh\nexec sleep 10\n"
};

fn warns_once() -> &'static str {
    if cfg!(windows) {
        "@echo off\r\n\
         if not exist calls 1>&2 echo warning: could not open directory 'gone/': No such file or directory\r\n\
         echo add>>calls\r\n"
    } else {
        "#!/bin/sh\n\
         if [ ! -f calls ]; then\n\
             echo \"warning: could not open directory 'gone/': No such file or directory\" >&2\n\
         fi\n\
         echo add >>calls\n"
    }
}

#[tokio::test]
async fn a_failed_reflog_probe_is_not_a_missing_log() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let script = if cfg!(windows) {
        "@exit /b 128\r\n"
    } else {
        "#!/bin/sh\nexit 128\n"
    };
    let git = scripted(dir.path(), script, &cancel);
    assert!(matches!(git.reflog("HEAD").await, Err(Error::Git(_))));
}

#[tokio::test]
async fn a_directory_that_disappeared_during_add_does_not_block_the_patch() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), warns_once(), &cancel);
    git.stage().await.unwrap();
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 2);
}

fn warns_twice() -> &'static str {
    if cfg!(windows) {
        "@echo off\r\n\
         if exist twice exit /b 1\r\n\
         if exist once echo add>twice\r\n\
         if exist once 1>&2 echo warning: could not open directory 'locked/': Permission denied\r\n\
         if not exist once 1>&2 echo warning: could not open directory 'gone/': Permission denied\r\n\
         echo add>once\r\n"
    } else {
        "#!/bin/sh\n\
         [ -f twice ] && exit 1\n\
         if [ -f once ]; then echo add >twice; name=locked; else name=gone; fi\n\
         echo \"warning: could not open directory '$name/': Permission denied\" >&2\n\
         echo add >once\n"
    }
}

#[tokio::test]
async fn only_the_second_directory_warning_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), warns_twice(), &cancel);
    let Error::Staging(details) = git.stage().await.unwrap_err() else {
        panic!("expected a staging error");
    };
    assert_eq!(details.unreadable.shown, ["locked"]);
}

#[tokio::test]
async fn a_walk_retries_once_and_uses_only_the_last_result() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), warns_once(), &cancel);
    assert!(git.walk(&["status"]).await.unwrap().is_empty());
    let calls = fs::read_to_string(dir.path().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 2);

    let git = scripted(dir.path(), warns_twice(), &cancel);
    let error = git.walk(&["ls-files", "--others"]).await.unwrap_err();
    assert!(matches!(error, Error::Unreadable(dirs) if dirs.shown == ["locked"]));
}

#[tokio::test]
async fn a_failed_walk_keeps_the_directory_and_the_cause_instead_of_partial_output() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let script = if cfg!(windows) {
        "@echo off\r\n\
         echo partial\r\n\
         1>&2 echo warning: could not open directory 'src/': Permission denied\r\n\
         1>&2 echo fatal: index file corrupt\r\n\
         exit /b 1\r\n"
    } else {
        "#!/bin/sh\n\
         echo partial\n\
         echo \"warning: could not open directory 'src/': Permission denied\" >&2\n\
         echo 'fatal: index file corrupt' >&2\n\
         exit 1\n"
    };
    let git = scripted(dir.path(), script, &cancel);
    for command in ["status", "ls-files"] {
        let message = git.walk(&[command]).await.unwrap_err().to_string();
        assert!(message.contains("src"), "{message}");
        assert!(message.contains("fatal: index file corrupt"), "{message}");
    }
}

#[tokio::test]
async fn a_failed_listing_recovers_only_complete_unambiguous_names_from_add() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let message = "error: 'plain/' does not have a commit checked out\n\
                   error: 'lost?/' does not have a commit checked out\n\
                   error: 'bad\u{fffd}/' does not have a commit checked out\n\
                   error: 'line\nbreak/' does not have a commit checked out\n\
                   error: 'cut/' does not have a commit checked out";
    fs::write(dir.path().join("message"), message).unwrap();
    let script = if cfg!(windows) {
        "@echo off\r\n1>&2 type message\r\nexit /b 1\r\n"
    } else {
        "#!/bin/sh\ncat message >&2\nexit 1\n"
    };
    let git = scripted(dir.path(), script, &cancel);
    let Error::Staging(details) = git.stage().await.unwrap_err() else {
        panic!("expected a staging error");
    };
    assert_eq!(details.nested.shown, ["plain"]);
    assert_eq!(details.nested.more, 4);
}

#[tokio::test]
async fn a_listing_after_the_add_deadline_cannot_replace_the_original_failure() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), warns_once(), &cancel);
    let failed = if cfg!(windows) {
        "@echo off\r\n1>&2 echo error: 'inner/' does not have a commit checked out\r\nexit /b 1\r\n"
    } else {
        "#!/bin/sh\necho \"error: 'inner/' does not have a commit checked out\" >&2\nexit 1\n"
    };
    let other = tempfile::tempdir().unwrap();
    let add = scripted(other.path(), failed, &cancel);
    let deadline = std::future::ready(());
    let output = add.walk_output(&["add"]).await.unwrap();
    let result = crate::worktree::staging::check(&git, &output, deadline).await;
    assert!(matches!(result, Err(Error::Staging(it)) if it.nested.shown == ["inner"]));
    assert!(!dir.path().join("calls").exists());
}

#[tokio::test]
async fn only_a_status_walk_refuses_a_tracked_file_access_error() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let script = if cfg!(windows) {
        "@echo off\r\n\
         1>&2 echo warning: unable to access 'ignore': Permission denied\r\n\
         1>&2 echo src/code: Permission denied\r\n"
    } else {
        "#!/bin/sh\n\
         echo \"warning: unable to access 'ignore': Permission denied\" >&2\n\
         echo 'src/code: Permission denied' >&2\n"
    };
    let git = scripted(dir.path(), script, &cancel);
    assert!(git.run(&["status"]).await.unwrap().is_empty());
    let result = git.walk(&["status"]).await;
    assert!(matches!(result, Err(Error::Git(line)) if line == "src/code: Permission denied"));
}

#[tokio::test]
async fn successful_add_with_unreadable_directories_stops_the_patch() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let mut script = String::from(if cfg!(windows) {
        "@echo off\r\n"
    } else {
        "#!/bin/sh\n"
    });
    for i in 0..12 {
        let line = format!("warning: could not open directory 'dir{i}/': Permission denied");
        if cfg!(windows) {
            script.push_str(&format!("1>&2 echo {line}\r\n"));
        } else {
            script.push_str(&format!("echo \"{line}\" >&2\n"));
        }
    }
    let git = scripted(dir.path(), &script, &cancel);
    let result = crate::worktree::submodules::stage_the_rest(&git)
        .await
        .map(|_| ());
    let error = result.unwrap_err();
    let Error::Staging(details) = &error else {
        panic!("{error:?}");
    };
    assert_eq!(details.unreadable.shown.len(), 10);
    assert_eq!(details.unreadable.more, 2);
    let model = error.to_string();
    assert!(
        model.contains("\"dir9\"") && model.contains("and 2 more"),
        "{model}"
    );
    assert!(!model.contains("dir10"), "{model}");
    assert!(model.contains("restore access"), "{model}");
}

#[tokio::test]
async fn a_slow_answer_about_an_included_file_is_a_timeout() {
    if !on_ci() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let own = root.join(".git");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("config"), "").unwrap();
    fs::write(dir.path().join("shared"), "").unwrap();
    let dirs = Dirs {
        common: own.clone(),
        own,
    };
    let cancel = CancellationToken::new();
    let git = scripted(&root, SLOW_GIT, &cancel);
    let listed = b"local\0file:.git/config\0include.path\n../../shared\0";
    assert_eq!(TIME_LIMIT, Duration::from_secs(3));
    let mounts = git_place::Mounts::read();
    let answer = git.includes(listed, &dirs, mounts).await.map(|_| ());
    assert!(
        matches!(answer, Err(Error::IncludeTimeout(limit)) if limit == TIME_LIMIT),
        "{answer:?}"
    );
}

#[tokio::test]
async fn a_timeout_leaves_the_patch_in_doubt_only_while_writing() {
    if !on_ci() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let mut git = scripted(dir.path(), SLOW_GIT, &cancel);
    git.timeout = Duration::from_millis(100);
    let check = git.patch(b"patch", Step::Check).await.unwrap_err();
    assert!(
        matches!(check, Error::Timeout(limit) if limit == git.timeout),
        "{check}"
    );
    let write = git.patch(b"patch", Step::Apply).await.unwrap_err();
    assert!(write.to_string().contains("may have written"), "{write}");
    assert!(write.to_string().contains("git timed out"), "{write}");
}

#[tokio::test]
async fn a_fatal_git_error_is_preserved_in_both_patch_checks() {
    if !on_ci() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let script = if cfg!(windows) {
        "@echo off\r\n1>&2 echo fatal: corrupt patch\r\nexit /b 128\r\n"
    } else {
        "#!/bin/sh\necho 'fatal: corrupt patch' >&2\nexit 128\n"
    };
    let git = scripted(dir.path(), script, &cancel);
    for step in [Step::Check, Step::Verify] {
        let error = git.patch(b"patch", step).await.unwrap_err();
        assert!(
            matches!(&error, Error::Git(why) if why.trim() == "fatal: corrupt patch"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn exit_one_without_stderr_is_a_git_error_in_both_patch_checks() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let script = if cfg!(windows) {
        "@exit /b 1\r\n"
    } else {
        "#!/bin/sh\nexit 1\n"
    };
    let git = scripted(dir.path(), script, &cancel);
    for step in [Step::Check, Step::Verify] {
        let error = git.patch(b"patch", step).await.unwrap_err();
        assert!(
            matches!(&error, Error::Git(why) if !why.is_empty()),
            "{error}"
        );
    }
}

#[tokio::test]
async fn exit_one_with_stderr_means_a_conflict_before_writing_and_a_partial_patch_afterwards() {
    if !on_ci() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let script = if cfg!(windows) {
        "@echo off\r\n1>&2 echo patch does not apply\r\nexit /b 1\r\n"
    } else {
        "#!/bin/sh\necho 'patch does not apply' >&2\nexit 1\n"
    };
    let git = scripted(dir.path(), script, &cancel);
    let check = git.patch(b"patch", Step::Check).await.unwrap_err();
    assert!(matches!(check, Error::Conflict(why) if why.trim() == "patch does not apply"));
    let verify = git.patch(b"patch", Step::Verify).await.unwrap_err();
    assert!(matches!(verify, Error::Partial(why) if why.trim() == "patch does not apply"));
    let write = git.patch(b"patch", Step::Apply).await.unwrap_err();
    assert!(matches!(write, Error::ApplyFailed(_)));
}

#[cfg(unix)]
#[tokio::test]
async fn an_interrupted_patch_check_reports_the_signal_when_git_said_nothing() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    if !on_ci() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), "#!/bin/sh\nkill -TERM $$\n", &cancel);
    let status = ExitStatus::from_raw(15).to_string();
    for step in [Step::Verify, Step::Check] {
        let error = git.patch(b"patch", step).await.unwrap_err();
        assert!(
            matches!(&error, Error::Git(why) if why == &status),
            "{error}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn git_keeps_both_streams_and_the_exit_code_when_stderr_fills_the_pipe() {
    if !on_ci() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let script = "#!/bin/sh\ncat >&2\necho done\nexit 7\n";
    let mut git = scripted(dir.path(), script, &cancel);
    git.timeout = Duration::from_secs(5);
    let data = vec![b'x'; 1024 * 1024];
    let output = git
        .launch(&["status"], input(&data).unwrap())
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(output.stdout, b"done\n");
    assert_eq!(output.stderr, data);
}

/// Settings on a network drive are for the project and its original there, not for a directory that
/// commands may write.
#[cfg(windows)]
#[test]
fn only_the_project_and_its_original_count_as_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let [project, original, open] = ["project", "original", "open"].map(|it| dir.path().join(it));
    let closed = Closed {
        writable: vec![open.clone()],
        original: Some(original.clone()),
        ..Closed::default()
    };
    let found = program(&project, &closed).unwrap();
    assert_eq!(found.projects, [project.clone(), original.clone()]);
    assert_eq!(found.closed, [open, project, original]);
}

#[cfg(windows)]
#[test]
fn git_leaves_the_console_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let test = "worktree::git::tests::git_in_this_console";
    naparnik_testkit::check_console_is_left_alone(dir.path(), test).unwrap();
}

/// The program changes the code page of its console and writes down the page it has got.
#[cfg(windows)]
#[tokio::test]
#[ignore = "run by git_leaves_the_console_as_it_was in a console of its own"]
async fn git_in_this_console() {
    const SCRIPT: &str = "@echo off\r\n\
        powershell.exe -NoProfile -NonInteractive -Command \
        \"[Console]::OutputEncoding = [Text.Encoding]::UTF8\" <nul >nul\r\n\
        powershell.exe -NoProfile -NonInteractive -Command \
        \"[Console]::OutputEncoding.CodePage\" <nul >page.txt 2>&1\r\n";
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), SCRIPT, &cancel);
    git.run(&["status"]).await.unwrap();
    // The change was made, in the console of the program that stands for Git.
    let page = fs::read(dir.path().join("page.txt")).unwrap();
    let page = String::from_utf8_lossy(&page);
    assert!(page.contains("65001"), "{page}");
}

#[cfg(any(unix, windows))]
#[tokio::test]
async fn a_cancelled_git_leaves_nothing_of_it_running() {
    if !on_ci() {
        return;
    }
    // It ends by itself after a minute, also when the test fails. The batch file writes the id to
    // the file, with what PowerShell says on a fault.
    #[cfg(windows)]
    const SCRIPT: &str = "@echo off\r\n\
        powershell.exe -NoProfile -NonInteractive -Command \
        \"[Console]::Out.WriteLine($PID); [Console]::Out.Flush(); Start-Sleep 60\" \
        <nul >pid.txt 2>&1\r\n";
    #[cfg(unix)]
    const SCRIPT: &str = "#!/bin/sh\nsleep 60 & echo $! > pid.txt\nwait\n";
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let git = scripted(dir.path(), SCRIPT, &cancel);
    let stop = async {
        let pid = running_pid(&dir.path().join("pid.txt")).await;
        cancel.cancel();
        pid.unwrap()
    };
    let (result, pid) = tokio::join!(git.run(&["status"]), stop);
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    wait_until_gone(pid).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn a_git_timeout_stops_the_child_even_if_only_it_still_holds_the_pipes() {
    if !on_ci() {
        return;
    }
    for last in ["wait", "exit 0"] {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let script = format!("#!/bin/sh\nsleep 60 & echo $! > pid.txt\n{last}\n");
        let mut git = scripted(dir.path(), &script, &cancel);
        git.timeout = Duration::from_secs(3);
        let file = dir.path().join("pid.txt");
        let (result, pid) = tokio::join!(git.run(&["status"]), running_pid(&file));
        assert!(
            matches!(result, Err(Error::Timeout(_))),
            "{last}: {result:?}"
        );
        wait_until_gone(pid.unwrap()).await.unwrap();
    }
}
