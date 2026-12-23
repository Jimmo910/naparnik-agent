//! The layer's decisions and argument list; what the kernel does with them is tested with the real
//! program (`crates/naparnik-cli/tests/linux_landlock.rs`).

use std::io;

use super::*;
use crate::sandbox::ProbeOutput;

/// Answers like a working `bwrap`, but the probe of the layer does not end.
#[cfg(unix)]
struct LayerStuck;

#[cfg(unix)]
impl ProbeRunner for LayerStuck {
    fn run(&self, argv: &[String]) -> io::Result<ProbeOutput> {
        if argv.iter().any(|arg| arg == PROBE_ARG) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "too long"));
        }
        Ok(ProbeOutput {
            success: true,
            status: String::new(),
            stderr: String::new(),
        })
    }
}

/// Also in `required`: commands run, so the missing layer has to be said.
// The paths are Unix ones: `path_arg` refuses any other.
#[cfg(unix)]
#[test]
fn a_probe_of_the_layer_that_does_not_end_is_said_at_the_start() {
    use std::sync::Arc;

    use crate::config::SandboxMode;
    use crate::sandbox::CommandSandbox;
    use crate::sandbox::bwrap::BwrapBackend;

    // Neither path has to exist: the runner starts nothing.
    let backend = BwrapBackend::with_program(Some("/usr/bin/bwrap".into()))
        .with_landlock(Some("/opt/naparnik".into()));
    let policy = SandboxPolicy {
        network: true,
        ..SandboxPolicy::default()
    };
    let backend = Arc::new(backend);
    let sandbox = CommandSandbox::new(SandboxMode::Required, policy, backend, &LayerStuck);
    assert!(sandbox.is_active(), "{}", sandbox.status_line());
    let line = text::landlock_timed_out("too long");
    assert_eq!(sandbox.detail(), Some(line.clone()));
    assert_eq!(sandbox.start_warnings(), [line]);
}

/// Answers the probe with this error output.
struct Answer(&'static str);

impl ProbeRunner for Answer {
    fn run(&self, argv: &[String]) -> io::Result<ProbeOutput> {
        assert_eq!(argv[0], "wrapped");
        assert_eq!(argv[2..], [CHILD_ARG, PROBE_ARG]);
        Ok(ProbeOutput {
            success: true,
            status: String::new(),
            stderr: self.0.to_owned(),
        })
    }
}

fn wrapped(argv: &[String]) -> Result<Vec<String>, SandboxError> {
    let mut out = vec!["wrapped".to_owned()];
    out.extend(argv.iter().cloned());
    Ok(out)
}

fn probed(program: &Path, policy: &SandboxPolicy, answer: &'static str) -> Layer {
    let layer = Layer::new(Some(program.to_path_buf()));
    layer.probe(policy, &["/proc"], wrapped, &Answer(answer));
    layer
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn the_answer_decides() {
    for (answer, status) in [
        ("landlock version 0\n", Some(Status::NoKernel)),
        ("landlock version 1\n", Some(Status::TooOld)),
        ("noise\nlandlock version 9\n", Some(Status::Active(9))),
        ("landlock version ?\n", None),
        ("error: unexpected argument\n", None),
        ("", None),
    ] {
        assert_eq!(status_in(answer), status, "{answer}");
    }
}

// The paths are Unix ones: `path_arg` refuses any other.
#[cfg(unix)]
#[test]
fn an_active_layer_starts_our_program() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("naparnik");
    std::fs::write(&program, "one").unwrap();
    let ours = program.to_str().unwrap();
    let policy = SandboxPolicy::default();
    let mut mounts = BwrapMounts {
        write_roots: vec![PathBuf::from("/work/p")],
        private_tmp: vec![(PathBuf::from("/data/s/tmp"), PathBuf::from("/tmp"))],
        ..BwrapMounts::default()
    };
    let argv = strings(&["sh", "-c", "echo hi"]);

    let layer = probed(&program, &policy, "landlock version 7\n");
    assert_eq!(layer.status(), Some(Status::Active(7)));
    let tail = [
        "/dev", "/proc", "/work/p", "/tmp", "--", "sh", "-c", "echo hi",
    ];
    let mut expected = strings(&[ours, CHILD_ARG]);
    expected.extend(strings(&tail));
    assert_eq!(layer.command(&mounts, &argv), expected);
    mounts.network = true;
    expected.insert(2, SOCKETS_ARG.to_owned());
    assert_eq!(layer.command(&mounts, &argv), expected);

    // Another build in its place, then none: commands go on without the layer.
    std::fs::write(&program, "another").unwrap();
    assert_eq!(layer.command(&mounts, &argv), argv);
    std::fs::rename(&program, dir.path().join("gone")).unwrap();
    assert_eq!(layer.command(&mounts, &argv), argv);
}

#[cfg(unix)]
#[test]
fn without_the_layer_the_command_is_as_before() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("naparnik");
    std::fs::write(&program, "one").unwrap();
    let argv = strings(&["true"]);
    let open = SandboxPolicy::default();
    let hiding = SandboxPolicy {
        read_deny: vec![dir.path().to_path_buf()],
        ..SandboxPolicy::default()
    };
    for (layer, status) in [
        (
            probed(&program, &open, "landlock version 0\n"),
            Some(Status::NoKernel),
        ),
        (
            probed(&program, &open, "landlock version 1\n"),
            Some(Status::TooOld),
        ),
        (
            probed(&program, &hiding, "landlock version 9\n"),
            Some(Status::NoProgram),
        ),
        (Layer::default(), None),
    ] {
        assert_eq!(layer.status(), status);
        assert_eq!(layer.command(&BwrapMounts::default(), &argv), argv);
    }
}
