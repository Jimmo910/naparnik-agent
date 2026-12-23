use std::collections::HashMap;

use super::*;

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn no_restart(_key: &str) -> std::io::Error {
    panic!("restarted")
}

#[test]
fn no_key_and_no_marker_is_plain() {
    assert!(matches!(start_with(&env(&[]), no_restart), Start::Plain));
    assert!(matches!(
        start_with(&env(&[(KEY_VAR, "  \n")]), no_restart),
        Start::Plain
    ));
}

#[test]
fn the_key_in_the_variable_restarts_and_a_failed_restart_goes_on() {
    let mut seen = None;
    let start = start_with(&env(&[(KEY_VAR, "nk-1")]), |key| {
        seen = Some(key.to_owned());
        std::io::Error::other("exec failed")
    });
    assert_eq!(seen.as_deref(), Some("nk-1"));
    assert!(matches!(start, Start::NotRestarted(_)), "{start:?}");
}

/// No loop: with the marker (any value) the program never restarts, also with the key still in
/// the variable. (No small numbers above 2: in the test process another test may own them.)
#[test]
fn the_marker_never_restarts() {
    for marker in ["", "x", "-1", "0", "2", "1000000"] {
        let start = start_with(&env(&[(KEY_FD_VAR, marker), (KEY_VAR, "nk-1")]), no_restart);
        assert!(matches!(start, Start::BadMarker(_)), "{marker}: {start:?}");
    }
}

/// A failed restart is warned about on every Unix (macOS: a sandboxed command
/// reads the variable; Linux: a command without the sandbox does).
#[test]
fn the_restart_warning_is_for_unix() {
    let warning = restart_warning(&std::io::Error::other("boom"));
    assert_eq!(warning.is_some(), cfg!(unix));
    if let Some(w) = warning {
        assert!(w.contains("boom") && w.contains("naparnik login"), "{w}");
        let readable = if cfg!(target_os = "macos") {
            crate::text::KEY_ENV_READABLE_MACOS
        } else {
            crate::text::KEY_ENV_READABLE_LINUX
        };
        assert!(w.contains(readable), "{w}");
    }
}

#[test]
fn the_program_env_answers_the_key_from_the_pipe() {
    let piped = PipedKey(Some("nk-piped".to_owned()));
    let program = ProgramEnv {
        piped: &piped,
        key_reads: None,
    };
    assert_eq!(program.var(KEY_VAR).as_deref(), Some("nk-piped"));
    // Other names come from the real environment (the test process has `PATH`).
    assert_eq!(program.var("PATH"), SystemEnv.var("PATH"));
    let none = PipedKey::default();
    assert_eq!(
        ProgramEnv {
            piped: &none,
            key_reads: None
        }
        .var(KEY_VAR),
        SystemEnv.var(KEY_VAR)
    );
    assert_eq!(format!("{piped:?}"), "PipedKey(..)");
}

#[cfg(unix)]
mod unix {
    use std::io::Write as _;
    use std::os::fd::{AsRawFd as _, IntoRawFd as _};
    use std::time::{Duration, Instant};

    use super::*;
    use crate::keypipe::unix::{MAX_KEY_BYTES, looks_like_key};

    /// A pipe holding `content`, its writer closed; the read end handed over as a number (the
    /// receiver closes it, as the restarted program does).
    fn pipe_with(content: &[u8]) -> String {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(content).unwrap();
        drop(writer);
        reader.into_raw_fd().to_string()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_key_comes_through_the_pipe() {
        isolated_eof(
            "keypipe::tests::unix::the_key_comes_through_the_pipe",
            || {
                let marker = pipe_with(b"nk-test-not-a-real-key");
                assert_eq!(receive(&marker).unwrap(), "nk-test-not-a-real-key");
                let start = start_with(&env(&[(KEY_FD_VAR, &pipe_with(b"nk-2"))]), no_restart);
                let Start::Received(key) = start else {
                    panic!("{start:?}")
                };
                assert_eq!(key, PipedKey(Some("nk-2".to_owned())));
            },
        )
        .await;
    }

    #[test]
    fn bogus_markers_give_no_key() {
        for marker in [
            "",
            "abc",
            "3x",
            "-4",
            "0",
            "1",
            "2",
            "1048577",
            "99999999999",
        ] {
            assert!(receive(marker).is_err(), "{marker}");
        }
        // A number no descriptor has (far above the open-files limit).
        assert!(receive("1000000").is_err());
    }

    /// A regular file is not the restart's pipe: no key, and the descriptor stays open.
    #[test]
    fn a_file_descriptor_is_refused_and_left_open() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"nk-from-a-file").unwrap();
        let marker = file.as_raw_fd().to_string();
        assert!(receive(&marker).is_err());
        file.write_all(b"still open").unwrap();
    }

    /// A pipe whose writer is still open (not the restart's): no key, no hang, and the
    /// descriptor is left open: the writer can still write into it.
    #[test]
    fn a_pipe_with_an_open_writer_does_not_block() {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"partial").unwrap();
        let started = Instant::now();
        let fd = reader.into_raw_fd();
        let got = receive(&fd.to_string());
        assert!(got.is_err(), "{got:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        writer
            .write_all(b"more")
            .expect("the reader was closed by receive");
        nix::unistd::close(fd).unwrap();
    }

    /// The inode of the open descriptor `fd`.
    fn inode(fd: i32) -> u64 {
        use std::os::unix::fs::MetadataExt as _;
        std::fs::metadata(format!("/dev/fd/{fd}")).unwrap().ino()
    }

    /// A finished pipe whose content is not one line of printable text is not
    /// the restart's: no key, and the descriptor is left open (still the same pipe).
    #[test]
    fn content_that_is_not_a_key_is_refused_and_left_open() {
        for content in [&b""[..], b"\n", b"two\nlines\n", b"bell\x07", b"nk-\xff"] {
            let (reader, mut writer) = std::io::pipe().unwrap();
            writer.write_all(content).unwrap();
            drop(writer);
            let fd = reader.into_raw_fd();
            let before = inode(fd);
            assert!(receive(&fd.to_string()).is_err(), "{content:?}");
            assert_eq!(inode(fd), before, "{content:?}: closed");
            nix::unistd::close(fd).unwrap();
        }
    }

    #[test]
    fn what_looks_like_a_key() {
        for key in [
            "nk-1",
            "nk-1\n",
            "nk-1\r\n",
            "\nnk-1",
            " Bearer nk-2 \n",
            "Bearer\tnk-3",
        ] {
            assert!(looks_like_key(key), "{key:?}");
        }
        for not in ["", " \n", "\t", "a\nb", "a\rb", "a\u{7}b", "a\u{1b}[0m"] {
            assert!(!looks_like_key(not), "{not:?}");
        }
    }

    /// The parent checks the descriptor by opening it again, as the new process
    /// will, not by `stat`. A FIFO whose own permissions deny the open (what a security module
    /// denying the open of `/proc/self/fd` looks like): `stat` of `/dev/fd/N` says "a FIFO" (a
    /// check by `stat` would pass), the open fails, so the restart is not made and the key not
    /// lost.
    /// Linux: on macOS `/dev/fd` hands out a duplicate without a permission check.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_descriptor_that_cannot_be_opened_again_is_not_restarted_with() {
        use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _, PermissionsExt as _};
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("fifo");
        // Not the `mkfifo` program: a child started while another test holds a pipe's writer
        // would keep a copy of it open until its exec, and that test's pipe would not end.
        nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let open = || {
            std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
                .open(&fifo)
        };
        let held = open().unwrap();
        std::fs::set_permissions(&fifo, std::fs::Permissions::from_mode(0o000)).unwrap();
        if open().is_ok() {
            eprintln!("skipped: permissions do not stop this user (root)");
            return;
        }
        let fd = held.as_raw_fd();
        let stat = std::fs::metadata(format!("/dev/fd/{fd}")).unwrap();
        assert!(stat.file_type().is_fifo());
        let err = crate::keypipe::unix::reopenable(fd).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{err}");
        let (reader, _writer) = std::io::pipe().unwrap();
        crate::keypipe::unix::reopenable(reader.as_raw_fd()).unwrap();
    }

    #[tokio::test(flavor = "current_thread")]
    async fn an_oversized_or_non_utf8_content_is_refused() {
        const TEST: &str = "keypipe::tests::unix::an_oversized_or_non_utf8_content_is_refused";
        isolated_eof(TEST, || {
            assert!(receive(&pipe_with(&vec![b'k'; MAX_KEY_BYTES + 1])).is_err());
            assert_eq!(
                receive(&pipe_with(&vec![b'k'; MAX_KEY_BYTES]))
                    .unwrap()
                    .len(),
                MAX_KEY_BYTES
            );
            assert!(receive(&pipe_with(b"nk-\xff")).is_err());
        })
        .await;
    }

    async fn isolated_eof(test: &str, assertions: fn()) {
        const RECEIPT: &str = "isolated keypipe EOF assertions completed";
        let isolated_args = ["--exact", test, "--test-threads=1", "--nocapture"];
        if !std::env::args_os()
            .skip(1)
            .eq(isolated_args.map(std::ffi::OsString::from))
        {
            // Create the pipes only after exec, with no sibling libtest test able
            // to keep a writer open briefly while starting another process.
            let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
            child
                .args(isolated_args)
                .env_clear()
                .stdin(std::process::Stdio::null())
                .kill_on_drop(true);
            let output = tokio::time::timeout(Duration::from_secs(10), child.output())
                .await
                .expect("isolated keypipe test timed out")
                .unwrap();
            assert!(
                output.status.success(),
                "isolated keypipe test failed: {}",
                output.status
            );
            assert!(
                output
                    .stdout
                    .split(|byte| *byte == b'\n')
                    .any(|line| line == RECEIPT.as_bytes()),
                "isolated keypipe assertions did not run"
            );
            return;
        }

        assertions();
        // libtest may have printed its running-test prefix on the current line.
        println!("\n{RECEIPT}");
    }

    /// The parent's half without `exec`: a key that does not fit, or that the new process would
    /// refuse (two lines), is refused before anything is created.
    #[test]
    fn a_key_too_long_is_not_restarted_with() {
        let err = restart(&"k".repeat(MAX_KEY_BYTES + 1));
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
        let err = restart("nk-1\nnk-2");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{err}");
    }
}
