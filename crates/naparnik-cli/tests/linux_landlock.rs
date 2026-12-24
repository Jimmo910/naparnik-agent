//! The second layer of the Linux sandbox for real: `bwrap` starts this program, which takes the
//! rights away from itself and becomes the command (`naparnik_core::sandbox::bwrap::landlock`).
//! Every ban is first shown to be one: without the layer the same command gets through.
//!
//! A kernel without Landlock (also one where it is switched off at boot) runs only what holds
//! there; each other test prints a "skipped: ..." line, also under
//! `NAPARNIK_REQUIRE_SANDBOX_TESTS`: that is about `bwrap`, which can be installed.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::ffi::OsString;
use std::fs;
use std::io::{Read as _, Write as _};
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::{SocketAddr, UnixListener};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use naparnik_core::sandbox::bwrap::BwrapBackend;
use naparnik_core::sandbox::bwrap::landlock::{CHILD_ARG, PROBE_ARG, REPORT};
use naparnik_core::sandbox::bwrap::view::tool_dirs;
use naparnik_core::sandbox::{Availability, SandboxBackend, SandboxPolicy};
use naparnik_tools::command::SystemProbeRunner;

const PROGRAM: &str = env!("CARGO_BIN_EXE_naparnik");

/// Past the capture of the test harness: wanted in the log of a green run too.
fn report(line: &str) {
    let _ = writeln!(std::io::stderr(), "landlock: {line}");
}

/// The version the program finds in this kernel (0: none).
fn kernel_version() -> u32 {
    let out = Command::new(PROGRAM)
        .args([CHILD_ARG, PROBE_ARG])
        .output()
        .unwrap();
    let said = String::from_utf8(out.stderr).unwrap();
    said.trim().strip_prefix(REPORT).unwrap().parse().unwrap()
}

/// `false` with a visible line when the kernel's version is below `wanted`.
fn kernel_has(wanted: u32) -> bool {
    let version = kernel_version();
    if version < wanted {
        report(&format!("skipped: needs version {wanted}, here {version}"));
    }
    version >= wanted
}

struct Stand {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    outside: PathBuf,
    policy: SandboxPolicy,
    /// The sandbox with the layer (where the kernel has it) and without.
    layered: BwrapBackend,
    plain: BwrapBackend,
}

/// `None`: no working bwrap here (a failure where the sandbox tests must run).
fn stand(network: bool) -> Option<Stand> {
    // Outside the host's `/tmp`, which commands see otherwise.
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    let [project, outside, data] = ["project", "outside", "data"].map(|name| base.join(name));
    for dir in [&project, &outside, &data] {
        fs::create_dir(dir).unwrap();
    }
    let policy = SandboxPolicy {
        project_root: project.clone(),
        write_roots: vec![project.clone()],
        read_deny: vec![data.clone()],
        data_dir: data,
        // The tools of this host, and a directory a command sees and may not write.
        home: naparnik_core::sandbox::home_dir(),
        tool_dirs: tool_dirs(&|name| std::env::var_os(name)),
        readable: vec![outside.clone()],
        network,
        ..SandboxPolicy::default()
    };
    let backend = |program: Option<&str>| {
        let found = BwrapBackend::find(std::env::var_os("PATH").as_deref(), &[]);
        let backend = found.with_landlock(program.map(PathBuf::from));
        match backend.probe_policy(&policy, &SystemProbeRunner) {
            Availability::Available => Some(backend),
            Availability::Unavailable(why) => {
                assert!(
                    std::env::var_os("NAPARNIK_REQUIRE_SANDBOX_TESTS").is_none(),
                    "bwrap does not work here: {why}"
                );
                report(&format!("skipped: no bwrap ({why})"));
                None
            }
        }
    };
    Some(Stand {
        layered: backend(Some(PROGRAM))?,
        plain: backend(None)?,
        _tmp: tmp,
        project,
        outside,
        policy,
    })
}

impl Stand {
    /// Runs `script` in the project: (success, stdout + stderr).
    fn run(&self, backend: &BwrapBackend, script: &str) -> (bool, String) {
        let argv = ["sh", "-c", script].map(str::to_owned);
        execute(&backend.wrap(&self.policy, &argv).unwrap(), &self.project)
    }
}

fn execute(argv: &[String], cwd: &Path) -> (bool, String) {
    let out = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(cwd)
        .output()
        .unwrap();
    let mut said = String::from_utf8_lossy(&out.stdout).into_owned();
    said.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.success(), said)
}

/// On every kernel: `doctor`'s line and the start of a command agree with what the kernel has.
#[test]
fn the_layer_is_used_exactly_where_the_kernel_has_it() {
    let Some(s) = stand(false) else { return };
    let version = kernel_version();
    let line = s.layered.detail().unwrap();
    report(&format!("version {version}; {line}"));
    assert_eq!(line.contains("включён"), version >= 2, "{line}");
    let argv = s.layered.wrap(&s.policy, &["true".to_owned()]).unwrap();
    assert_eq!(argv.iter().any(|arg| arg == CHILD_ARG), version >= 2);
    let (ok, out) = s.run(&s.layered, "echo made > file && cat file");
    assert!(ok && out == "made\n", "{out}");
}

/// `bwrap` and our program start without the variables of the loader, with the layer and without:
/// of a library that is not there only the command inside complains, once.
#[test]
fn only_the_command_gets_the_variables_of_the_loader() {
    let Some(s) = stand(false) else { return };
    let missing = "/nonexistent/naparnik-test.so";
    let script = "echo \"value=$LD_PRELOAD\"";
    let start = |argv: &[String], vars: &[(String, OsString)]| {
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).current_dir(&s.project);
        for (name, value) in vars {
            cmd.env(name, value);
        }
        let out = cmd.output().unwrap();
        let mut said = String::from_utf8_lossy(&out.stdout).into_owned();
        said.push_str(&String::from_utf8_lossy(&out.stderr));
        said
    };
    let complaints = |said: &str| said.matches("cannot be preloaded").count();
    let argv = ["sh", "-c", script].map(str::to_owned);
    let vars = vec![("LD_PRELOAD".to_owned(), OsString::from(missing))];
    let plain = start(&argv, &vars);
    if cfg!(target_env = "gnu") {
        assert_eq!(complaints(&plain), 1, "{plain}");
    }
    for backend in [&s.layered, &s.plain] {
        let backend = backend.clone().with_loader_vars(vars.clone());
        let wrapped = backend.wrap(&s.policy, &argv).unwrap();
        let said = start(&wrapped, &backend.launcher_env(&s.policy));
        assert!(said.contains(&format!("value={missing}")), "{said}");
        assert_eq!(complaints(&said), complaints(&plain), "{said}");
    }
}

/// The gap the layer closes: a named pipe on a read-only mount opens for writing.
#[test]
fn a_named_pipe_outside_the_project_cannot_be_written() {
    let Some(s) = stand(false) else { return };
    let pipe = s.outside.join("control");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    // Not blocking: a writer can open the pipe, and a read without one ends at once.
    let mut reader = fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::fcntl::OFlag::O_NONBLOCK.bits())
        .open(&pipe)
        .unwrap();
    let write = format!("echo command > '{}'", pipe.display());
    let mut got = String::new();
    let (ok, out) = s.run(&s.plain, &write);
    reader.read_to_string(&mut got).unwrap();
    assert!(ok && got == "command\n", "control: {out}");
    if !kernel_has(2) {
        return;
    }
    got.clear();
    let (ok, out) = s.run(&s.layered, &write);
    reader.read_to_string(&mut got).unwrap();
    assert!(!ok && out.contains("ermission denied"), "{out}");
    assert_eq!(got, "");
}

/// Not even in a user namespace of its own can a command change the mounts.
#[test]
fn mounts_cannot_be_changed() {
    let Some(s) = stand(false) else { return };
    let mount = "unshare --user --map-root-user --mount mount -t tmpfs none /tmp";
    let (ok, out) = s.run(&s.plain, mount);
    if !ok {
        report(&format!("skipped: no mounts here even without it: {out}"));
        return;
    }
    if kernel_has(2) {
        let (ok, out) = s.run(&s.layered, mount);
        assert!(!ok, "{out}");
    }
}

/// With the network an abstract socket of a program outside is reachable without the layer.
#[test]
fn abstract_sockets_outside_are_out_of_reach() {
    let Some(s) = stand(true) else { return };
    let name = format!("naparnik-test-{}", std::process::id());
    let address = SocketAddr::from_abstract_name(&name).unwrap();
    let _listener = UnixListener::bind_addr(&address).unwrap();
    let connect =
        format!("python3 -c \"import socket; socket.socket(socket.AF_UNIX).connect('\\0{name}')\"");
    let (ok, out) = s.run(&s.plain, &connect);
    assert!(ok, "control: {out}");
    if kernel_has(6) {
        let (ok, out) = s.run(&s.layered, &connect);
        assert!(!ok && out.contains("not permitted"), "{out}");
    }
}

/// Everyday work, each in a directory of its own; what is not installed is named in the log.
const TOOLS: &[(&str, &str, &str)] = &[
    (
        "files and devices",
        "true",
        "mkdir -p a/b && echo 1 > a/f && mv a/f a/b/g && ln a/b/g h && ln -s h l && \
         echo 22 > h && rm -r a h l && echo x > /tmp/t && cp /tmp/t . && mv /tmp/t /var/tmp/ && \
         echo x > /dev/null && echo x > /dev/shm/t && echo x > /dev/stdout && \
         { sleep 9 & kill $!; }",
    ),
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
         printf 'all: a\\na: m.c\\n\\tcc -o $@ m.c\\n' > Makefile && make && ./a",
    ),
    (
        "cargo",
        "cargo --version",
        "mkdir src && printf '[package]\\nname = \"tiny\"\\nversion = \"0.0.0\"\\n\
         edition = \"2024\"\\n[workspace]\\n' > Cargo.toml && \
         printf '#[test]\\nfn t() {}\\n' > src/lib.rs && \
         cargo build --offline && cargo test --offline",
    ),
    (
        "python",
        "python3 --version",
        "printf 'import multiprocessing as m, os, subprocess, tempfile\\n\
         with tempfile.TemporaryDirectory() as d: os.mkdir(d + \"/x\")\\n\
         subprocess.run([\"true\"], check=True)\\n\
         with m.get_context(\"fork\").Pool(2) as p: assert p.map(abs, [-1]) == [1]\\n' > t.py && \
         python3 t.py",
    ),
];

/// On every kernel: with all the layers this one has.
#[test]
fn everyday_tools_work() {
    let Some(s) = stand(false) else { return };
    // The settings of the cargo that runs this test are not the invented project's.
    let clean = "unset CARGO_BUILD_TARGET RUSTFLAGS RUSTC_WRAPPER; \
                 export CARGO_TARGET_DIR=\"$PWD/target\"";
    for (at, (name, installed, script)) in TOOLS.iter().enumerate() {
        if !s.run(&s.layered, installed).0 {
            report(&format!("{name}: not installed here, not checked"));
            continue;
        }
        let script = format!("mkdir {at} && cd {at} && {clean} && {script}");
        let (ok, out) = s.run(&s.layered, &script);
        assert!(ok, "{name}: {out}");
        report(&format!("{name}: works"));
    }
}

/// The program becomes the command: its exit code, its output, and the shell's codes for a
/// command that cannot be started. On every kernel.
#[test]
fn the_command_takes_the_place_of_the_program() {
    let start = |argv: &[&str]| {
        Command::new(PROGRAM)
            .args([CHILD_ARG, "/dev", "--"])
            .args(argv)
            .output()
            .unwrap()
    };
    let out = start(&["sh", "-c", "echo \"$1\"; exit 7", "sh", "--"]);
    assert_eq!(
        (out.status.code(), &out.stdout[..]),
        (Some(7), &b"--\n"[..])
    );
    let out = start(&["/nonexistent/program"]);
    assert_eq!(out.status.code(), Some(127));
    assert_eq!(start(&["/dev"]).status.code(), Some(126));
}

/// Not a check but a measurement for the log, on every kernel: what the start through our program
/// adds to a command.
#[test]
fn the_cost_of_a_command_start_is_reported() {
    const ROUNDS: usize = 31;
    let median = |argv: &[&str]| {
        let mut times: Vec<_> = (0..ROUNDS)
            .map(|_| {
                let start = Instant::now();
                assert!(
                    Command::new(argv[0])
                        .args(&argv[1..])
                        .status()
                        .unwrap()
                        .success()
                );
                start.elapsed()
            })
            .collect();
        times.sort();
        times[ROUNDS / 2]
    };
    let through = median(&[PROGRAM, CHILD_ARG, "/dev", "/proc", "/tmp", "--", "true"]);
    report(&format!(
        "median of {ROUNDS} starts of `true`: through the program {through:?}, directly {:?} \
         (kernel version {})",
        median(&["true"]),
        kernel_version(),
    ));
}
