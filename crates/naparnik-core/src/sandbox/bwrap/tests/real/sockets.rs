//! Unix sockets without the network. Every listener is the test's own, in a directory the
//! test made.

use std::os::unix::net::{UnixDatagram, UnixListener};
use std::time::{Duration, Instant};

use super::view::with_tools;
use super::*;

/// A listener at a path no mask covers (the fixture's home, and a read-only directory of the
/// kind of `/var/lib`): out of reach without the network, reachable with it. The same command
/// without the filter does connect: it is the filter that closes the path.
#[test]
fn a_socket_outside_every_mask_is_reachable_only_with_the_network() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    for sock in [f.home.join("own.sock"), f.base.join("outside/visible.sock")] {
        let _listener = UnixListener::bind(&sock).unwrap();
        let argv = ["python3", "-c", CONNECT, sock.to_str().unwrap()];
        let (ok, out) = run_argv(&b, &policy(&f, false), &f.project, &argv);
        assert!(
            !ok && out.contains("Permission denied"),
            "{}: {out}",
            sock.display()
        );
        let (ok, out) = run_argv(&b, &policy(&f, true), &f.project, &argv);
        assert!(ok && out.contains("connected"), "{}: {out}", sock.display());
        let (ok, out) = run_unfiltered(&b, &policy(&f, false), &f.project, &argv);
        assert!(ok && out.contains("connected"), "{}: {out}", sock.display());
    }
}

const PAIRS: &str = "import socket\n\
    for kind in (socket.SOCK_STREAM, socket.SOCK_SEQPACKET):\n\
    \x20   a, b = socket.socketpair(socket.AF_UNIX, kind)\n\
    \x20   a.send(b'x')\n\
    \x20   assert b.recv(1) == b'x'\n\
    socket.socket(socket.AF_INET).close()\n\
    print('pairs work')\n";

const DATAGRAM: &str = "import socket, sys\n\
    a, b = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)\n\
    a.sendto(b'x', sys.argv[1])\n\
    print('sent')\n";

const IO_URING: &str = "import ctypes, errno\n\
    libc = ctypes.CDLL(None, use_errno=True)\n\
    made = libc.syscall(425, 4, ctypes.create_string_buffer(256))\n\
    assert made == -1 and ctypes.get_errno() == errno.ENOSYS, made\n\
    print('no io_uring')\n";

const GLOBAL_FAMILIES: &str = "import errno, socket\n\
    for family in (21, 34, 40, 42):\n\
    \x20   try:\n\
    \x20       socket.socket(family, socket.SOCK_DGRAM)\n\
    \x20   except OSError as e:\n\
    \x20       assert e.errno == errno.EACCES, (family, e)\n\
    \x20   else:\n\
    \x20       raise SystemExit(f'{family} opened')\n\
    print('families refused')\n";

/// Families that ignore the network namespace (a virtual machine's `AF_VSOCK` to its host) are
/// refused by the filter, whatever this kernel has of them.
#[test]
fn families_past_the_network_namespace_are_refused() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let argv = ["python3", "-c", GLOBAL_FAMILIES];
    let (ok, out) = run_argv(&b, &policy(&f, false), &f.project, &argv);
    assert!(ok && out.contains("families refused"), "{out}");
}

/// The session's probe with the filter passes here, and nothing refuses its commands.
#[test]
fn the_probe_with_the_filter_passes() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let p = policy(&f, false);
    let start = Instant::now();
    let available = b.probe_policy(&p, &crate::sandbox::tests::TestRunner);
    report(&format!("the probe took {:?}", start.elapsed()));
    assert_eq!(available, Availability::Available);
    assert_eq!(b.preflight(&p), Ok(()));
}

/// Connected pairs and IP sockets work under the filter; the two ways around `socket` do not: a
/// datagram pair (it could send to the test's own listener by its path, and without the filter it
/// does) and io_uring.
#[test]
fn pairs_work_and_the_ways_around_the_filter_do_not() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let p = policy(&f, false);
    for (script, said) in [(PAIRS, "pairs work"), (IO_URING, "no io_uring")] {
        let (ok, out) = run_argv(&b, &p, &f.project, &["python3", "-c", script]);
        assert!(ok && out.contains(said), "{out}");
    }
    let sock = f.home.join("log");
    let listener = UnixDatagram::bind(&sock).unwrap();
    listener.set_nonblocking(true).unwrap();
    let argv = ["python3", "-c", DATAGRAM, sock.to_str().unwrap()];
    let (ok, out) = run_argv(&b, &p, &f.project, &argv);
    assert!(!ok && out.contains("Permission denied"), "{out}");
    assert!(listener.recv(&mut [0; 8]).is_err(), "a datagram arrived");
    let (ok, out) = run_unfiltered(&b, &p, &f.project, &argv);
    assert!(ok && out.contains("sent"), "{out}");
    assert_eq!(listener.recv(&mut [0; 8]).unwrap(), 1);
}

/// Listeners in the write roots (the project, a `TMPDIR`) are masked too, seen without the
/// filter; with the network they are reachable.
#[test]
fn sockets_in_the_write_roots_are_masked() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    fs::create_dir_all(f.temp.join("agent")).unwrap();
    for sock in [f.project.join("sub/dev.sock"), f.temp.join("agent/s")] {
        let _listener = UnixListener::bind(&sock).unwrap();
        b.files_changed();
        let argv = ["python3", "-c", CONNECT, sock.to_str().unwrap()];
        let (ok, out) = run_unfiltered(&b, &policy(&f, false), &f.project, &argv);
        assert!(
            !ok && !out.contains("connected"),
            "{}: {out}",
            sock.display()
        );
        let (ok, out) = run_argv(&b, &policy(&f, true), &f.project, &argv);
        assert!(ok && out.contains("connected"), "{}: {out}", sock.display());
    }
}

/// A damaged or missing filter file (changed between the wrapping and the start): the command
/// does not run.
#[test]
fn a_command_never_runs_without_its_filter() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let argv = ["touch".to_owned(), "ran".to_owned()];
    let wrapped = b.wrap(&f.project_policy(), &argv).unwrap();
    let file = PathBuf::from(&wrapped[3]);
    let program = fs::read(&file).unwrap();
    for damaged in [Some(&program[..80]), Some(&[][..]), None] {
        match damaged {
            Some(bytes) => fs::write(&file, bytes).unwrap(),
            None => fs::rename(&file, file.with_extension("gone")).unwrap(),
        }
        let (ok, out) = execute(&wrapped, &f.project);
        assert!(!ok && !f.project.join("ran").exists(), "{out}");
    }
    let (ok, out) = run(&b, &f.project_policy(), &f.project, "touch ran");
    assert!(ok && f.project.join("ran").exists(), "{out}");
}

/// A line of the test's report, past the capture of the test harness.
fn report(line: &str) {
    let _ = writeln!(std::io::stderr(), "socket filter: {line}");
}

/// Invented small projects: (what, is it installed, what is run in a new directory of its own).
const TOOLS: &[(&str, &str, &str)] = &[
    (
        "git",
        "git --version",
        "git init -q a && cd a && echo x > f && git add f && \
         git -c user.name=n -c user.email=n@example.com commit -qm one && cd .. && \
         git clone -q a b && cd b && git gc -q && git fsck && git log --oneline",
    ),
    (
        "make and cc",
        "make --version && cc --version",
        "printf 'int main(void){return 0;}\\n' > m.c && \
         printf 'all: a b\\na b: m.c\\n\\tcc -o $@ m.c\\n' > Makefile && make -j4 && ./a && ./b",
    ),
    (
        "cargo",
        "cargo --version",
        "mkdir src && printf '[package]\\nname = \"tiny\"\\nversion = \"0.0.0\"\\nedition = \"2024\"\\n\
         [workspace]\\n' > Cargo.toml && \
         printf '#[test]\\nfn t() { assert!(std::os::unix::net::UnixStream::pair().is_ok()); }\\n' \
         > src/lib.rs && cargo build --offline && cargo test --offline",
    ),
    (
        "python unittest, subprocess, multiprocessing and asyncio",
        "python3 --version",
        "printf 'import asyncio, multiprocessing as m, subprocess, unittest\\n\
         class T(unittest.TestCase):\\n\
         \\tdef test(self):\\n\
         \\t\\tsubprocess.run([\"true\"], check=True)\\n\
         \\t\\tasyncio.run(asyncio.sleep(0))\\n\
         \\t\\twith m.get_context(\"fork\").Pool(2) as p: self.assertEqual(p.map(abs, [-1, 2]), [1, 2])\\n' \
         > test_t.py && python3 -m unittest",
    ),
    (
        "pytest",
        "python3 -m pytest --version",
        "printf 'def test_t():\\n\\tassert True\\n' > test_t.py && python3 -m pytest -q",
    ),
    (
        "npm",
        "npm --version",
        "printf '{\"name\":\"tiny\",\"version\":\"0.0.0\",\"scripts\":{\"test\":\"node t.js\"}}' \
         > package.json && printf 'require(\"child_process\").fork(\"c.js\").on(\"message\", () => {})' \
         > t.js && printf 'process.send(1); process.disconnect()' > c.js && \
         npm_config_cache=$PWD/cache npm test --offline",
    ),
];

/// Everyday tools under the filter. Those that are not installed here are named in one line
/// at the end of the output.
#[test]
fn everyday_tools_work_under_the_filter() {
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let p = with_tools(policy(&f, false));
    let mut missing = Vec::new();
    for (at, (name, installed, script)) in TOOLS.iter().enumerate() {
        // The settings of the cargo that runs this test and of this host (a target directory
        // outside the sandbox) are not the invented project's.
        let clean = "unset CARGO_BUILD_TARGET RUSTFLAGS RUSTC_WRAPPER; \
                     export CARGO_TARGET_DIR=\"$PWD/target\"";
        if !run(&b, &p, &f.project, installed).0 {
            missing.push(*name);
            continue;
        }
        let dir = f.temp.join(at.to_string());
        fs::create_dir(&dir).unwrap();
        let (ok, out) = run(&b, &p, &dir, &format!("{clean}; {script}"));
        assert!(ok, "{name}: {out}");
        report(&format!("{name}: works"));
    }
    if !missing.is_empty() {
        report(&format!(
            "NOT CHECKED, not installed here: {}",
            missing.join(", ")
        ));
    }
}

/// What the filter breaks (README): a program that listens on a Unix socket of its own, here the
/// manager process of Python's `multiprocessing`.
#[test]
fn a_program_with_its_own_unix_socket_fails_without_the_network() {
    let Some(b) = backend() else { return };
    if !have_python() {
        return;
    }
    let f = fixture("proj", "tmp");
    let script = "import multiprocessing\nmultiprocessing.Manager()\nprint('manager works')";
    let argv = ["python3", "-c", script];
    let (ok, out) = run_argv(&b, &policy(&f, false), &f.project, &argv);
    assert!(!ok && out.contains("Permission denied"), "{out}");
    let (ok, out) = run_argv(&b, &policy(&f, true), &f.project, &argv);
    assert!(ok && out.contains("manager works"), "{out}");
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

/// Not a check but a measurement for the log: what the filter and the search of `TMPDIR` (here
/// 4000 files in 40 directories, near its limit) add to the start of a command.
#[test]
fn the_cost_of_a_command_start_is_reported() {
    const ROUNDS: usize = 31;
    let Some(b) = backend() else { return };
    let f = fixture("proj", "tmp");
    let p = policy(&f, false);
    let argv = ["true".to_owned()];
    let timed = |work: &dyn Fn()| {
        let start = Instant::now();
        work();
        start.elapsed()
    };
    let wrap = || {
        median(
            (0..ROUNDS)
                .map(|_| timed(&|| drop(b.wrap(&p, &argv))))
                .collect(),
        )
    };
    let empty = wrap();
    for dir in 0..40 {
        let dir = f.temp.join(dir.to_string());
        fs::create_dir(&dir).unwrap();
        for file in 0..100 {
            fs::write(dir.join(file.to_string()), "").unwrap();
        }
    }
    let full = wrap();
    let filtered = b.wrap(&p, &argv).unwrap();
    let plain = without_filter(&filtered);
    let (mut with, mut without) = (Vec::new(), Vec::new());
    for _ in 0..ROUNDS {
        with.push(timed(&|| assert!(execute(&filtered, &f.project).0)));
        without.push(timed(&|| assert!(execute(&plain, &f.project).0)));
    }
    report(&format!(
        "median of {ROUNDS}: start with the filter {:?}, without {:?}; wrapping with an empty \
         TMPDIR {empty:?}, with 4000 files in it {full:?}",
        median(with),
        median(without),
    ));
}
