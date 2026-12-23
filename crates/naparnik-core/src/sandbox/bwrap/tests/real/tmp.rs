//! Sockets of terminal multiplexers and editors in the host's `/tmp` and in the per-user
//! runtime directory. Every socket here is the test's own listener (or its own tmux server) in a
//! directory the test made; nothing of the user's is touched.

use std::os::unix::net::UnixListener;

use super::*;

/// The test's own directory in the host's `/tmp` (not `TMPDIR`: the sockets of tmux and screen
/// live in `/tmp` itself).
fn host_tmp_dir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("naparnik-sock-")
        .tempdir_in("/tmp")
        .unwrap()
}

/// The fixture's policy with the system temp directory `/tmp` as its temp write root, as a
/// session with `TMPDIR` unset has it.
fn session_policy(f: &Fixture, network: bool) -> SandboxPolicy {
    let mut p = policy(f, network);
    p.write_roots = vec![f.project.clone(), PathBuf::from("/tmp")];
    p
}

/// A listener on a socket in the host's `/tmp` (a stand-in for `/tmp/tmux-<uid>/default`)
/// cannot be reached from a command, with the network or without it: the sandbox's `/tmp` is a
/// directory of its own.
#[test]
fn a_socket_in_the_host_tmp_is_not_reachable() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let dir = host_tmp_dir();
    let sock = dir.path().join("default");
    let _listener = UnixListener::bind(&sock).unwrap();
    for network in [false, true] {
        let argv = ["python3", "-c", CONNECT, sock.to_str().unwrap()];
        let start = if network { run_argv } else { run_unfiltered };
        let (ok, out) = start(&b, &session_policy(&f, network), &f.project, &argv);
        assert!(
            !ok && !out.contains("connected"),
            "network {network}: {out}"
        );
    }
}

/// The real tmux, when the host has it: the test's own server on a socket in its own directory
/// in `/tmp`; `tmux -S <socket> run-shell` from a command must not run anything outside. The
/// server is stopped by its PID.
#[test]
fn a_tmux_server_in_the_host_tmp_is_not_reachable() {
    let Some(b) = backend() else { return };
    let has_tmux = Command::new("tmux")
        .arg("-V")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_tmux {
        let _ = writeln!(
            std::io::stderr(),
            "skipped: no tmux here (the plain listener test covers /tmp)"
        );
        return;
    }
    let f = fixture("proj", "tmp");
    let dir = host_tmp_dir();
    let sock = dir.path().join("default");
    let sock_text = sock.to_str().unwrap();
    let tmux = |args: &[&str]| {
        Command::new("tmux")
            .args(["-S", sock_text, "-f", "/dev/null"])
            .args(args)
            .env("HOME", &f.home)
            .output()
            .unwrap()
    };
    assert!(tmux(&["new-session", "-d", "sleep 120"]).status.success());
    let pid_out = tmux(&["display-message", "-p", "#{pid}"]);
    let pid = String::from_utf8_lossy(&pid_out.stdout).trim().to_owned();
    let marker = f.base.join("outside/escaped");
    let shell = format!("touch '{}'", marker.display());
    let argv = ["tmux", "-S", sock_text, "run-shell", shell.as_str()];
    let (_, out) = run_unfiltered(&b, &session_policy(&f, false), &f.project, &argv);
    std::thread::sleep(std::time::Duration::from_millis(300));
    let escaped = marker.exists();
    if !pid.is_empty() {
        let _ = Command::new("kill").arg(&pid).status();
    }
    assert!(!escaped, "the command ran in the tmux server: {out}");
}

/// `TMPDIR` under the per-user runtime directory (a write root inside a masked directory, here
/// the test's own stand-in): the mask is not dropped; everything next to the path to the write
/// root is masked instead. The write root works, the session bus next to it is not reachable, a
/// sibling directory is empty, another user's directory is empty too.
#[test]
fn a_write_root_inside_a_mask_masks_its_siblings() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let run_user = f.base.join("outside/ru");
    let mine = run_user.join("1");
    let tmpdir = mine.join("tmp");
    fs::create_dir_all(&tmpdir).unwrap();
    fs::create_dir_all(mine.join("gnupg")).unwrap();
    fs::write(mine.join("gnupg/key"), SECRET).unwrap();
    fs::create_dir_all(run_user.join("2/x")).unwrap();
    let bus = mine.join("bus");
    let _bus = UnixListener::bind(&bus).unwrap();
    let b = b.with_socket_masks(vec![run_user.clone()]);
    let mut p = policy(&f, false);
    p.write_roots.push(tmpdir.clone());
    // A socket in the write root itself, which stays visible, gets a mask of its own.
    let own = tmpdir.join("own");
    let _own = UnixListener::bind(&own).unwrap();
    for socket in [&bus, &own] {
        let argv = ["python3", "-c", CONNECT, socket.to_str().unwrap()];
        let (ok, out) = run_unfiltered(&b, &p, &f.project, &argv);
        assert!(!ok && !out.contains("connected"), "{out}");
    }
    let script = format!(
        "echo t > '{0}/t' && cat '{0}/t' && ls -A '{1}' '{2}'; cat '{3}'",
        tmpdir.display(),
        mine.join("gnupg").display(),
        run_user.join("2").display(),
        mine.join("gnupg/key").display(),
    );
    let (_, out) = run(&b, &p, &f.project, &script);
    assert!(out.starts_with("t\n"), "{out}");
    assert!(!out.contains(SECRET) && !out.contains("x\n"), "{out}");
    assert_eq!(fs::read_to_string(tmpdir.join("t")).unwrap(), "t\n");
}

/// Commands can make temp files in `/tmp` and `/var/tmp` (`mktemp` too), the next command of
/// the session sees them, the host's `/tmp` does not; the session's directory goes with the
/// session.
#[test]
fn the_private_tmp_works_for_the_session_and_goes_with_it() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let base = f.data.join("sandbox-tmp");
    let name = format!(
        "naparnik-private-{}",
        f.base.file_name().unwrap().to_string_lossy()
    );
    let p = session_policy(&f, false);
    let first = format!(
        "set -e; echo one > /tmp/{name}; echo two > /var/tmp/{name}; t=$(mktemp); echo three > \"$t\"; cat \"$t\""
    );
    let (ok, out) = run(&b, &p, &f.project, &first);
    assert!(ok && out == "three\n", "{out}");
    let (ok, out) = run(
        &b,
        &p,
        &f.project,
        &format!("cat /tmp/{name} /var/tmp/{name}"),
    );
    assert!(ok && out == "one\ntwo\n", "{out}");
    assert!(!Path::new("/tmp").join(&name).exists());
    assert!(!Path::new("/var/tmp").join(&name).exists());
    let dir = b.private_tmp_dir().unwrap();
    assert!(dir.starts_with(&base));
    assert_eq!(
        fs::read_to_string(dir.join("tmp").join(&name)).unwrap(),
        "one\n"
    );
    b.close();
    assert!(!dir.exists());
}

/// A project inside the host's `/tmp` (a write root below the private one) still works: it is
/// bound from the host on top, its secrets are hidden, files written there are the host's.
#[test]
fn a_project_in_the_host_tmp_still_works() {
    let Some(b) = backend() else { return };
    let dir = host_tmp_dir();
    let base = fs::canonicalize(dir.path()).unwrap();
    let project = base.join("proj");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join(".env"), SECRET).unwrap();
    let data = base.join("data");
    fs::create_dir_all(&data).unwrap();
    let p = SandboxPolicy {
        project_root: project.clone(),
        secret_names: SECRET_NAMES,
        read_deny: vec![data.clone()],
        write_roots: vec![project.clone(), PathBuf::from("/tmp")],
        data_dir: data,
        ..SandboxPolicy::default()
    };
    let (ok, out) = run(
        &b,
        &p,
        &project,
        "echo made > made.txt && cat made.txt; cat .env",
    );
    assert!(
        out.starts_with("made\n") && !out.contains(SECRET),
        "{ok}: {out}"
    );
    assert_eq!(
        fs::read_to_string(project.join("made.txt")).unwrap(),
        "made\n"
    );
    let session = b.private_tmp_dir().unwrap();
    b.close();
    assert!(!session.exists());
}

/// The default masks of this host against the test's own listener in a one-off directory
/// it makes in the per-user runtime directory `/run/user/<uid>`. That directory is not in the view:
/// not reachable, with the network or without it. When the user opens the listener's directory or
/// the whole file system, only the masks are left: not reachable without the network, reachable
/// with it (the masks are not set then: the documented choice).
#[test]
fn the_default_masks_hide_a_socket_of_the_runtime_directory() {
    use std::os::unix::fs::MetadataExt;
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let uid = fs::metadata(&f.project).unwrap().uid();
    let runtime = PathBuf::from(format!("/run/user/{uid}"));
    if !runtime.is_dir() {
        skip(&format!("no {}", runtime.display()));
        return;
    }
    let dir = tempfile::Builder::new()
        .prefix("naparnik-test-")
        .tempdir_in(&runtime)
        .unwrap();
    let sock = dir.path().join("s");
    let _listener = UnixListener::bind(&sock).unwrap();
    let argv = ["python3", "-c", CONNECT, sock.to_str().unwrap()];
    let connect = |network: bool, opened: Option<&Path>| {
        let mut p = policy(&f, network);
        p.readable.extend(opened.map(Path::to_path_buf));
        let start = if network { run_argv } else { run_unfiltered };
        start(&b, &p, &f.project, &argv)
    };
    for network in [false, true] {
        let (ok, out) = connect(network, None);
        assert!(
            !ok && !out.contains("connected"),
            "network {network}: {out}"
        );
    }
    for opened in [dir.path(), Path::new("/")] {
        let (ok, out) = connect(false, Some(opened));
        assert!(
            !ok && !out.contains("connected"),
            "{}: {out}",
            opened.display()
        );
        let (ok, out) = connect(true, Some(opened));
        assert!(
            ok && out.contains("connected"),
            "{}: {out}",
            opened.display()
        );
    }
}

/// `TMPDIR` is a one-off directory of the test (a write root, as libpam-tmpdir's
/// `/tmp/user/<uid>` or `~/tmp` is). The first command tries to swap the session's `tmp` for a
/// link to the (fake) home, where the session's directory used to be (`TMPDIR`) and where it is
/// now (the data directory, hidden); the second must not get the home at `/tmp`. With the
/// directory in `TMPDIR` (before the fix) the swap went through and the second command printed
/// the home's marker.
#[test]
fn the_session_tmp_cannot_be_swapped_for_the_home() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    fs::write(f.home.join("home-marker"), "HOME-MARKER").unwrap();
    let p = policy(&f, false);
    let swap = |dir: &Path, up: &str| {
        format!(
            "for d in '{}'/naparnik-sandbox-*; do cd \"$d\" && mv tmp x && ln -s {up}home tmp \
             && echo swapped; done",
            dir.display()
        )
    };
    let (_, made) = run(&b, &p, &f.project, "echo made > /tmp/made && cat /tmp/made");
    assert_eq!(made, "made\n");
    let session = b.private_tmp_dir().unwrap();
    assert!(
        session.starts_with(f.data.join("sandbox-tmp")),
        "{}",
        session.display()
    );
    let (_, first) = run(&b, &p, &f.project, &swap(&f.temp, "../../"));
    let (_, again) = run(
        &b,
        &p,
        &f.project,
        &swap(&f.data.join("sandbox-tmp"), "../../../"),
    );
    let (_, second) = run(
        &b,
        &p,
        &f.project,
        "cat /tmp/home-marker; echo planted > /tmp/planted; cat /tmp/made",
    );
    assert!(
        !second.contains("HOME-MARKER") && !f.home.join("planted").exists(),
        "first: {first}\nagain: {again}\nsecond: {second}"
    );
    assert!(
        !first.contains("swapped") && !again.contains("swapped"),
        "{first}{again}"
    );
    assert!(second.contains("made"), "{second}");
    assert!(session.join("tmp/planted").is_file());
}

/// Two sessions (two backends) with the same policy each have their own `/tmp`: a file one
/// writes there is not in the other's; neither sees the data directory's contents.
#[test]
fn two_sessions_do_not_share_their_tmp() {
    let Some(one) = backend() else { return };
    let Some(two) = backend() else { return };
    let f = fixture("proj", "tmp");
    let p = policy(&f, false);
    let (ok, out) = run(
        &one,
        &p,
        &f.project,
        "echo one > /tmp/mine && cat /tmp/mine",
    );
    assert!(ok && out == "one\n", "{out}");
    let script = format!("cat /tmp/mine; ls -A /tmp '{}'", f.data.display());
    let (_, out) = run(&two, &p, &f.project, &script);
    assert!(
        !out.contains("one") && !out.contains("naparnik-sandbox"),
        "{out}"
    );
    let (ok, out) = run(&one, &p, &f.project, "cat /tmp/mine");
    assert!(ok && out == "one\n", "{out}");
    let (a, b) = (
        one.private_tmp_dir().unwrap(),
        two.private_tmp_dir().unwrap(),
    );
    assert_ne!(a, b);
    one.close();
    two.close();
    assert!(!a.exists() && !b.exists());
}

/// A listener of the test under the runtime directories the backend looks at (here the
/// test's own `outside/run`, read-only visible, outside every fixed mask): masked before
/// the command without the network, reachable with it.
#[test]
fn a_socket_in_the_runtime_directory_is_not_reachable() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let run_dir = f.base.join("outside/run");
    let sock = run_dir.join("db/.s.PGSQL.5432");
    fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let _listener = UnixListener::bind(&sock).unwrap();
    let b = b.with_runtime_dirs(vec![run_dir]);
    let argv = ["python3", "-c", CONNECT, sock.to_str().unwrap()];
    let (ok, out) = run_unfiltered(&b, &policy(&f, false), &f.project, &argv);
    assert!(!ok && !out.contains("connected"), "{out}");
    let (ok, out) = run_argv(&b, &policy(&f, true), &f.project, &argv);
    assert!(ok && out.contains("connected"), "{out}");
}

/// The sockets this process's environment names (here the test's own listeners: a tmux
/// socket named by `TMUX`, a screen directory named by `SCREENDIR`, an editor socket named by
/// `NVIM`, all under read-only visible paths) are masked without the network
/// ([`masks::from_env`]); with the network nothing is masked (the documented choice).
#[test]
fn sockets_named_by_the_environment_are_not_reachable() {
    use std::collections::HashMap;
    use std::ffi::OsString;
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let tmux = f.base.join("outside/tmux-1/default");
    let screen = f.base.join("outside/screens/1.pts-0.host");
    let nvim = f.base.join("outside/nvim-x/0");
    let mut listeners = Vec::new();
    for sock in [&tmux, &screen, &nvim] {
        fs::create_dir_all(sock.parent().unwrap()).unwrap();
        listeners.push(UnixListener::bind(sock).unwrap());
    }
    let vars: HashMap<&str, OsString> = [
        ("TMUX", format!("{},1,0", tmux.display())),
        ("SCREENDIR", screen.parent().unwrap().display().to_string()),
        ("NVIM", nvim.display().to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k, OsString::from(v)))
    .collect();
    let lookup = |name: &str| vars.get(name).cloned();
    let p = policy(&f, false);
    let b = b.with_more_socket_masks(super::super::super::masks::from_env(
        &lookup,
        Some(&f.home),
        &p.write_roots,
    ));
    for sock in [&tmux, &screen, &nvim] {
        let argv = ["python3", "-c", CONNECT, sock.to_str().unwrap()];
        let (ok, out) = run_unfiltered(&b, &p, &f.project, &argv);
        assert!(
            !ok && !out.contains("connected"),
            "{}: {out}",
            sock.display()
        );
        let (ok, out) = run_argv(&b, &policy(&f, true), &f.project, &argv);
        assert!(ok && out.contains("connected"), "{}: {out}", sock.display());
    }
}
