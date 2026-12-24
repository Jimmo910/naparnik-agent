//! A command the model runs must not find the API key in the environment of the `naparnik`
//! process itself. On macOS any process of the same user, also one under Seatbelt, reads the
//! exec-time environment of another (`sysctl` `KERN_PROCARGS2`; `unsetenv` does not clear it); on
//! Linux a command without the sandbox reads `/proc/<pid>/environ`. With the key in
//! `NAPARNIK_API_KEY` the program restarts itself without the variable and takes the key from an
//! inherited pipe instead (`crates/naparnik-cli/src/keypipe.rs`).
//!
//! The command reads the environment of its parent (the program) with `python3` and prints the
//! `NAPARNIK_*` entries and anything that looks like the fake key; a canary variable of the
//! program proves the read itself worked. It also lists the FIFOs among its own descriptors 3..63
//! and the marker variable of the restart: neither may reach it. A fake key only.
//!
//! A pipe the program inherited from its parent without `FD_CLOEXEC`
//! must not reach a command either (`crates/naparnik-cli/src/fds.rs`). The `inherited_*` tests
//! hold such a pipe open in this process, at a high number, while the binary runs; the command
//! looks for those numbers among its own descriptors.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::fd::RawFd;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use naparnik_testkit::{Expectation, MockResponse, MockServer, SseBuilder, split_every};
use serde_json::{Value, json};

const FAKE_KEY: &str = "fake-key-procargs-5b2e81";
const CANARY: &str = "NAPARNIK_E2E_CANARY=visible-31d7";
const CONV: &str = "11111111-2222-3333-4444-555555555555";
/// The warning of 0.1.0 at the start, when the key came from the variable on macOS.
const OLD_WARNING: &str = "может прочитать окружение процесса naparnik";

/// Prints the readable environment of each parent pid (`$PPID` of the shell and the parent of
/// `python3` itself): a line `read <pid> <bytes>`, then the `NAPARNIK_*` entries and every entry
/// with `fake-key`. No single quotes: it goes into `python3 -c '...'`.
const READER: &str = r#"
import ctypes, os, sys
pids = sorted({int(sys.argv[1]), os.getppid()})
for pid in pids:
    data = b""
    if sys.platform == "darwin":
        libc = ctypes.CDLL(None)
        mib = (ctypes.c_int * 3)(1, 49, pid)
        size = ctypes.c_size_t(0)
        if libc.sysctl(mib, 3, None, ctypes.byref(size), None, 0) == 0:
            buf = ctypes.create_string_buffer(size.value)
            if libc.sysctl(mib, 3, buf, ctypes.byref(size), None, 0) == 0:
                data = buf.raw[: size.value]
    else:
        try:
            data = open("/proc/%d/environ" % pid, "rb").read()
        except OSError as e:
            print("unreadable", pid, e)
    print("read", pid, len(data))
    for s in data.split(b"\0"):
        if s.startswith(b"NAPARNIK_") or b"fake-key" in s:
            print(s.decode("utf-8", "replace"))
"#;

/// The fd part of the command: the marker variable (if any) and every FIFO among the shell's own
/// descriptors 3..63 (stdin, stdout and stderr are the program's pipes and are skipped).
const FD_CHECK: &str = "echo marker=${NAPARNIK_KEY_FD:-none}; \
     fd=3; while [ $fd -lt 64 ]; do [ -p /dev/fd/$fd ] && echo fifo-$fd; fd=$((fd+1)); done; \
     echo end";

/// The lowest number the inherited pipe ends are moved to: above the 3..63 that [`FD_CHECK`]
/// scans and below the descriptors shells keep for themselves (bash: 255).
const INHERITED_FROM: RawFd = 120;

/// Both ends of a pipe that this test process holds open WITHOUT `FD_CLOEXEC`, at
/// [`INHERITED_FROM`] or above, as a CI runner can leave pipes open: every child of this process
/// (the binary, also the one other tests start meanwhile) inherits them across `exec`. Closed on
/// drop.
struct InheritablePipe {
    fds: [RawFd; 2],
}

impl InheritablePipe {
    fn open() -> Self {
        use nix::fcntl::{FcntlArg, fcntl};
        // `std::io::pipe` sets `FD_CLOEXEC`; `F_DUPFD` makes copies without it (POSIX). The
        // originals close at the end of this function.
        let (reader, writer) = std::io::pipe().unwrap();
        let fds = [
            fcntl(&reader, FcntlArg::F_DUPFD(INHERITED_FROM)).unwrap(),
            fcntl(&writer, FcntlArg::F_DUPFD(INHERITED_FROM)).unwrap(),
        ];
        Self { fds }
    }

    /// The command's check: `devfd-ok` when `/dev/fd` works in it at all (its stdout is there),
    /// `inherited-<n>` for each of the pipe's numbers it holds, then `end`.
    fn check(&self) -> String {
        let [r, w] = self.fds;
        format!(
            "[ -e /dev/fd/1 ] && echo devfd-ok; \
             for n in {r} {w}; do [ -e /dev/fd/$n ] && echo inherited-$n; done; echo end"
        )
    }
}

impl Drop for InheritablePipe {
    fn drop(&mut self) {
        for fd in self.fds {
            // This process made these duplicates and nothing else owns them.
            let _ = nix::unistd::close(fd);
        }
    }
}

struct Dirs {
    tmp: tempfile::TempDir,
}

impl Dirs {
    fn new() -> Self {
        Self::at(tempfile::tempdir().unwrap())
    }

    /// In cargo's temp directory of the target: bwrap gives the command its own `/tmp`, so a
    /// project in the host's `/tmp` would not be there.
    fn in_target() -> Self {
        Self::at(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap())
    }

    fn at(tmp: tempfile::TempDir) -> Self {
        std::fs::create_dir_all(tmp.path().join("project").join(".git")).unwrap();
        std::fs::create_dir_all(tmp.path().join("home")).unwrap();
        std::fs::create_dir_all(tmp.path().join("config")).unwrap();
        Self { tmp }
    }

    fn config_dir(&self) -> PathBuf {
        self.tmp.path().join("config")
    }

    /// The binary with a clean environment, the fake key in `NAPARNIK_API_KEY` and the canary.
    fn command(&self, base_url: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_naparnik"));
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("NAPARNIK_") {
                cmd.env_remove(&name);
            }
        }
        let (canary_name, canary_value) = CANARY.split_once('=').unwrap();
        cmd.current_dir(self.tmp.path().join("project"))
            .env("NAPARNIK_CONFIG_DIR", self.config_dir())
            .env("NAPARNIK_DATA_DIR", self.tmp.path().join("data"))
            .env("HOME", self.tmp.path().join("home"))
            .env("NAPARNIK_WORKMATE_HOME", self.tmp.path().join("home"))
            .env(
                "XDG_CONFIG_HOME",
                self.tmp.path().join("home").join(".config"),
            )
            .env("NAPARNIK_BASE_URL", base_url)
            // Keeps the proxy settings of this computer out.
            .env("HTTPS_PROXY", "")
            .env("NAPARNIK_API_KEY", FAKE_KEY)
            .env(canary_name, canary_value)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
}

fn p(rest: &str) -> String {
    format!("/public/v1{rest}")
}

fn expect_budget(server: &MockServer) {
    let body = json!({"limits": {"sliding_5h": {"used_percent": 1.0, "resets_at": null},
                                 "weekly": {"used_percent": 1.0, "resets_at": null}}});
    server.expect_request(Expectation::get(&p("/budget")).respond(MockResponse::json(200, &body)));
}

fn expect_messages(server: &MockServer, command: &str) {
    server.expect_request(
        Expectation::post(&p("/conversations")).respond(MockResponse::json(
            200,
            &json!({"uuid": CONV, "create_time": "2026-12-17T15:43:28.664486+00:00"}),
        )),
    );
    let args = json!({"command": command, "timeout_sec": 60}).to_string();
    let first = SseBuilder::new()
        .user_echo("u1", None)
        .assistant_start("a1", "u1")
        .assistant_final(
            "a1",
            "u1",
            "",
            &[("c1", "run_command", args.as_str())],
            "tool_calls",
            None,
        )
        .into_bytes();
    let second = SseBuilder::new()
        .tool_message("t1", "a1", "c1", "run_command", "ok", Some("..."))
        .assistant_start("a2", "t1")
        .text("a2", "Готово.")
        .assistant_final("a2", "t1", "Готово.", &[], "stop", None)
        .into_bytes();
    for (parent, role, sse) in [(Value::Null, "user", first), (json!("a1"), "tool", second)] {
        server.expect_request(
            Expectation::post(&p(&format!("/conversations/{CONV}/messages")))
                .json_body_contains(json!({"parent_uuid": parent, "role": role}))
                .respond(MockResponse::sse_chunks(
                    split_every(&sse, 61),
                    Duration::from_millis(1),
                )),
        );
    }
}

/// The text of the single `run_command` result the binary sent back.
fn command_output(server: &MockServer) -> String {
    let sent = server
        .received()
        .into_iter()
        .rev()
        .find(|r| r.method == "POST" && r.json()["role"] == "tool")
        .expect("no tool message");
    let content = sent.json()["content"][0]["content"].clone();
    content.as_str().unwrap().to_owned()
}

/// Runs `exec` once with the reader command; `sandbox_off`: user setting `[sandbox] mode = "off"`.
/// Returns (stderr, the command's output).
fn run_reader(sandbox_off: bool) -> (String, String) {
    let command = format!("python3 -c '{READER}' \"$PPID\"; {FD_CHECK}");
    let mode = if sandbox_off { Some("off") } else { None };
    run_exec(&Dirs::new(), mode, Key::Variable, &command)
}

/// Where the binary gets the fake key from.
#[derive(Clone, Copy)]
enum Key {
    /// `NAPARNIK_API_KEY`: the program restarts itself and takes the key from a pipe.
    Variable,
    /// The default key file `<config>/api_key`: no restart.
    File,
}

/// Runs `exec` once with `command` for `run_command`; `mode`: user setting `[sandbox] mode`.
/// Returns (stderr, the command's output).
fn run_exec(dirs: &Dirs, mode: Option<&str>, key: Key, command: &str) -> (String, String) {
    if let Some(mode) = mode {
        std::fs::write(
            dirs.config_dir().join("config.toml"),
            format!("[sandbox]\nmode = \"{mode}\"\n"),
        )
        .unwrap();
    }
    let server = MockServer::start();
    expect_budget(&server);
    expect_messages(&server, command);
    expect_budget(&server);
    let mut cmd = dirs.command(&server.url());
    if let Key::File = key {
        use std::os::unix::fs::PermissionsExt as _;
        let file = dirs.config_dir().join("api_key");
        std::fs::write(&file, format!("{FAKE_KEY}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        cmd.env_remove("NAPARNIK_API_KEY");
    }
    let out = cmd
        .args([
            "exec",
            "--keep",
            "--mode",
            "full-auto",
            "Прочитай окружение",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    // The key still reached the server: the program got it, from the pipe after the restart.
    for req in server.received() {
        assert_eq!(
            req.header("authorization"),
            Some(format!("Bearer {FAKE_KEY}").as_str()),
            "{}",
            req.path
        );
    }
    let output = command_output(&server);
    assert!(
        !stdout.contains(FAKE_KEY) && !stderr.contains(FAKE_KEY),
        "the key reached the terminal:\n{stdout}\n{stderr}"
    );
    (stderr, output)
}

/// What every variant checks in the command's output. Whole lines: on macOS the output also holds
/// the shell's own command line (its `KERN_PROCARGS2`), which contains the words of the checks.
fn assert_no_key(output: &str) {
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    assert!(
        lines.contains(&"end"),
        "the command did not finish: {output}"
    );
    assert!(
        !output.contains(FAKE_KEY),
        "the command read the key from the program's environment: {output}"
    );
    assert!(
        lines.contains(&"marker=none"),
        "the marker reached the command: {output}"
    );
    let fifo = |l: &&str| {
        l.strip_prefix("fifo-")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    assert!(
        !lines.iter().any(fifo),
        "a pipe descriptor reached the command: {output}"
    );
}

/// macOS, the command under Seatbelt (the default `auto` mode): `KERN_PROCARGS2` of the program
/// shows its environment (the canary) but not the key.
#[cfg(target_os = "macos")]
#[test]
fn a_sandboxed_command_does_not_find_the_key_in_the_program_environment() {
    let (stderr, output) = run_reader(false);
    assert!(
        output.contains(CANARY),
        "the read of the program's environment failed: {output}\n{stderr}"
    );
    assert_no_key(&output);
    assert!(!stderr.contains(OLD_WARNING), "{stderr}");
}

/// macOS and Linux, the sandbox off: `KERN_PROCARGS2` (macOS) or `/proc/<pid>/environ` (Linux) of
/// the program shows its environment but not the key. (Without a sandbox the command can still
/// read the user's key file; this checks only that the variable is gone.)
#[test]
fn an_unsandboxed_command_does_not_find_the_key_in_the_program_environment() {
    let (stderr, output) = run_reader(true);
    assert!(
        output.contains(CANARY),
        "the read of the program's environment failed: {output}\n{stderr}"
    );
    assert_no_key(&output);
    assert!(!stderr.contains(OLD_WARNING), "{stderr}");
}

/// What every `inherited_*` variant checks in the command's output.
fn assert_not_inherited(output: &str, stderr: &str) {
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    assert!(
        lines.contains(&"end"),
        "the command did not finish: {output}\n{stderr}"
    );
    assert!(
        lines.contains(&"devfd-ok"),
        "/dev/fd does not work in the command, the check proves nothing: {output}"
    );
    assert!(
        !lines.iter().any(|l| l.starts_with("inherited-")),
        "a descriptor the program inherited reached the command: {output}"
    );
}

/// No sandbox, the key in the variable: the inherited pipe goes through the restart (`exec`
/// keeps it) and must still not reach the command.
#[test]
fn inherited_pipe_does_not_reach_an_unsandboxed_command_after_the_restart() {
    let pipe = InheritablePipe::open();
    let (stderr, output) = run_exec(&Dirs::new(), Some("off"), Key::Variable, &pipe.check());
    assert_not_inherited(&output, &stderr);
}

/// No sandbox, the key from the key file: no restart.
#[test]
fn inherited_pipe_does_not_reach_an_unsandboxed_command_without_a_restart() {
    let pipe = InheritablePipe::open();
    let (stderr, output) = run_exec(&Dirs::new(), Some("off"), Key::File, &pipe.check());
    assert_not_inherited(&output, &stderr);
}

/// The command in the sandbox (`required`: Seatbelt on macOS, bwrap on Linux); neither closes
/// inherited descriptors by itself. Linux without a working bwrap: a visible skip line, or a
/// failure where `NAPARNIK_REQUIRE_SANDBOX_TESTS=1`.
#[test]
fn inherited_pipe_does_not_reach_a_sandboxed_command() {
    if !sandbox_works() {
        return;
    }
    let pipe = InheritablePipe::open();
    let (stderr, output) = run_exec(
        &Dirs::in_target(),
        Some("required"),
        Key::Variable,
        &pipe.check(),
    );
    assert_not_inherited(&output, &stderr);
}

#[cfg(target_os = "macos")]
fn sandbox_works() -> bool {
    true
}

#[cfg(not(target_os = "macos"))]
fn sandbox_works() -> bool {
    use std::io::Write as _;

    use naparnik_core::sandbox::bwrap::BwrapBackend;
    use naparnik_core::sandbox::{Availability, SandboxBackend as _};
    use naparnik_tools::command::SystemProbeRunner;

    const REQUIRE: &str = "NAPARNIK_REQUIRE_SANDBOX_TESTS";
    let backend = BwrapBackend::find(std::env::var_os("PATH").as_deref(), &[]);
    match backend.probe(&SystemProbeRunner) {
        Availability::Available => true,
        Availability::Unavailable(why) => {
            assert!(
                std::env::var_os(REQUIRE).is_none_or(|v| v != "1"),
                "{REQUIRE}=1 and bwrap does not work here: {why}"
            );
            let _ = writeln!(std::io::stderr(), "skipped: no bwrap ({why})");
            false
        }
    }
}
