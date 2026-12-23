//! The probe with the socket filter and the narrow view ([`BwrapBackend`]'s `probe_policy`): one
//! start where they work, more only to tell a broken filter and a broken view from a broken `bwrap`.

use super::*;
use crate::config::SandboxMode;
use crate::model_text;
use crate::sandbox::{CommandSandbox, Prepared, ProbeOutput, Reads};

const REASON: &str = "bwrap: prctl(PR_SET_SECCOMP) failed";

/// `bwrap` starts, or does not, without the filter and with it, and in the narrow view.
struct Kernel {
    plain: bool,
    filtered: bool,
    narrow: bool,
    seen: std::sync::Mutex<Vec<bool>>,
}

impl Kernel {
    fn new(plain: bool, filtered: bool) -> Self {
        Self {
            plain,
            filtered,
            narrow: true,
            seen: std::sync::Mutex::default(),
        }
    }

    /// The starts so far: with the filter?
    fn starts(&self) -> Vec<bool> {
        self.seen.lock().unwrap().clone()
    }
}

impl ProbeRunner for Kernel {
    fn run(&self, argv: &[String]) -> std::io::Result<ProbeOutput> {
        let filter = argv.windows(2).any(|w| w == ["--seccomp", "3"]);
        if filter {
            assert_eq!(std::fs::read(&argv[3]).ok(), seccomp::program("x86_64"));
        }
        self.seen.lock().unwrap().push(filter);
        let is_whole = argv.windows(3).any(|w| w == ["--ro-bind", "/", "/"]);
        let starts = if filter { self.filtered } else { self.plain };
        Ok(ProbeOutput {
            success: starts && (is_whole || self.narrow),
            status: "exit status: 1".to_owned(),
            stderr: REASON.to_owned(),
        })
    }
}

fn backend() -> BwrapBackend {
    BwrapBackend::with_program(Some(PathBuf::from("/usr/bin/bwrap"))).with_arch("x86_64")
}

#[test]
fn a_working_filter_takes_one_start() {
    let policy = SandboxPolicy::default();
    let (backend, kernel) = (backend(), Kernel::new(true, true));
    let available = backend.probe_policy(&policy, &kernel);
    assert_eq!(available, Availability::Available);
    assert_eq!(kernel.starts(), [true]);
    assert_eq!(backend.preflight(&policy), Ok(()));
}

#[test]
fn with_the_network_the_filter_is_not_probed() {
    let policy = SandboxPolicy {
        network: true,
        ..SandboxPolicy::default()
    };
    let (backend, kernel) = (backend(), Kernel::new(true, false));
    let available = backend.probe_policy(&policy, &kernel);
    assert_eq!(available, Availability::Available);
    assert_eq!(kernel.starts(), [false]);
    assert_eq!(backend.preflight(&policy), Ok(()));
}

#[test]
fn a_bwrap_that_never_starts_is_unavailable() {
    let kernel = Kernel::new(false, false);
    let available = backend().probe_policy(&SandboxPolicy::default(), &kernel);
    assert!(matches!(available, Availability::Unavailable(why) if why.contains(REASON)));
    assert_eq!(kernel.starts(), [true, false]);
}

/// A kernel without seccomp filters: commands are refused in mode `auto` too, never run without
/// isolation, and the start of the session says why.
#[test]
fn a_broken_filter_refuses_commands_and_is_said_at_the_start() {
    for mode in [SandboxMode::Auto, SandboxMode::Required] {
        let kernel = Kernel::new(true, false);
        let policy = SandboxPolicy::default();
        let sandbox = CommandSandbox::new(mode, policy, Arc::new(backend()), &kernel);
        assert_eq!(kernel.starts(), [true, false, false]);
        assert_refuses_without_filter(&sandbox, REASON, model_text::SANDBOX_SOCKET_FILTER_FAILS);
    }
}

/// A processor without a filter: the same. Nothing is said of the second layer, which is not even
/// probed: no command runs.
#[test]
fn a_processor_without_a_filter_is_said_at_the_start() {
    for mode in [SandboxMode::Auto, SandboxMode::Required] {
        let kernel = Kernel::new(true, true);
        let backend = backend()
            .with_arch("riscv64")
            .with_landlock(Some(PathBuf::from("/opt/naparnik")));
        let policy = SandboxPolicy::default();
        let sandbox = CommandSandbox::new(mode, policy, Arc::new(backend), &kernel);
        assert_eq!(kernel.starts(), [false]);
        assert_eq!(sandbox.detail(), None);
        assert_refuses_without_filter(&sandbox, "riscv64", model_text::SANDBOX_NO_SOCKET_FILTER);
    }
}

/// Every command is refused with `reason`; the user reads it once at the start, as in
/// `naparnik doctor`, and the preamble gives the model `for_model` and no way around it.
fn assert_refuses_without_filter(sandbox: &CommandSandbox, reason: &str, for_model: &'static str) {
    let problem = sandbox.problem().unwrap();
    for part in [reason, "network = true", "mode = \"off\""] {
        assert!(problem.contains(part), "{problem}");
    }
    assert_eq!(sandbox.start_warnings(), [problem]);
    let Prepared::Refused(refusal) = sandbox.prepare(&strings(&["true"])) else {
        panic!("a command would run without the filter");
    };
    assert!(refusal.screen.contains(reason), "{}", refusal.screen);
    assert!(refusal.model.contains(for_model), "{}", refusal.model);
    let facts = sandbox.preamble().unwrap();
    assert_eq!(facts.reads, Reads::NoCommandRuns(for_model));
    let preamble = model_text::preamble_sandbox(facts, true);
    assert!(preamble.contains(for_model), "{preamble}");
    assert!(!preamble.contains("unsandboxed"), "{preamble}");
}

/// With the network no filter is needed: a missing or broken one changes nothing.
#[test]
fn with_the_network_nothing_is_said_of_the_filter() {
    let sandbox = |arch, filtered| {
        let policy = SandboxPolicy {
            network: true,
            ..SandboxPolicy::default()
        };
        let (backend, kernel) = (backend().with_arch(arch), Kernel::new(true, filtered));
        CommandSandbox::new(SandboxMode::Auto, policy, Arc::new(backend), &kernel)
    };
    let working = sandbox("x86_64", true).preamble().unwrap();
    assert!(!matches!(working.reads, Reads::NoCommandRuns(_)));
    for (arch, filtered) in [("x86_64", false), ("riscv64", true)] {
        let sandbox = sandbox(arch, filtered);
        assert!(sandbox.is_active(), "{}", sandbox.status_line());
        assert_eq!(sandbox.problem(), None);
        assert_eq!(sandbox.start_warnings(), Vec::<String>::new());
        assert_eq!(sandbox.preamble(), Some(working));
    }
}

/// Where a start hangs (a dead network mount, for one), commands are refused and no other program
/// is started: in the narrow view and with the whole file system alike, in mode `auto` too.
#[test]
fn a_view_that_does_not_start_in_time_refuses_commands() {
    #[derive(Default)]
    struct Hangs(std::sync::Mutex<usize>);
    impl ProbeRunner for Hangs {
        fn run(&self, _argv: &[String]) -> std::io::Result<ProbeOutput> {
            *self.0.lock().unwrap() += 1;
            Err(std::io::Error::new(std::io::ErrorKind::TimedOut, REASON))
        }
    }
    let hangs = Hangs::default();
    let policy = SandboxPolicy::default();
    let sandbox = CommandSandbox::new(SandboxMode::Auto, policy, Arc::new(backend()), &hangs);
    assert_eq!(*hangs.0.lock().unwrap(), 1);
    let problem = sandbox.problem().unwrap();
    assert!(problem.contains(REASON), "{problem}");
    assert!(problem.contains("readable = [\"/\"]"), "{problem}");
    let prepared = sandbox.prepare(&strings(&["true"]));
    assert!(matches!(prepared, Prepared::Refused(_)), "{prepared:?}");

    let wide = SandboxPolicy {
        readable: vec![PathBuf::from("/")],
        ..SandboxPolicy::default()
    };
    let sandbox = CommandSandbox::new(SandboxMode::Auto, wide, Arc::new(backend()), &hangs);
    assert_eq!(*hangs.0.lock().unwrap(), 2);
    assert_refuses_as_hanging(&sandbox);
}

/// The narrow view fails at once and the start that asks why, with the whole file system, hangs.
#[test]
fn a_bwrap_that_then_hangs_with_the_whole_view_refuses_commands() {
    struct HangsWhole;
    impl ProbeRunner for HangsWhole {
        fn run(&self, argv: &[String]) -> std::io::Result<ProbeOutput> {
            if argv.windows(3).any(|w| w == ["--ro-bind", "/", "/"]) {
                return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, REASON));
            }
            Ok(ProbeOutput {
                success: false,
                status: "exit status: 1".to_owned(),
                stderr: "no narrow view".to_owned(),
            })
        }
    }
    let policy = SandboxPolicy::default();
    let sandbox = CommandSandbox::new(SandboxMode::Auto, policy, Arc::new(backend()), &HangsWhole);
    assert_refuses_as_hanging(&sandbox);
}

/// Every command is refused, and the way out named is a restart or no sandbox, not a wider view.
fn assert_refuses_as_hanging(sandbox: &CommandSandbox) {
    let problem = sandbox.problem().unwrap();
    for part in [REASON, "mode = \"off\""] {
        assert!(problem.contains(part), "{problem}");
    }
    assert!(!problem.contains("readable"), "{problem}");
    let Prepared::Refused(refusal) = sandbox.prepare(&strings(&["true"])) else {
        panic!("a command would run without isolation");
    };
    assert!(
        refusal.model.contains("mode = \"off\""),
        "{}",
        refusal.model
    );
}

/// `bwrap` works, but not in the narrow view: no silent return to the whole file system and no
/// command without isolation; the user reads why.
#[test]
fn a_view_that_does_not_start_refuses_commands_and_is_named() {
    for network in [false, true] {
        let mut kernel = Kernel::new(true, true);
        kernel.narrow = false;
        let policy = SandboxPolicy {
            network,
            ..SandboxPolicy::default()
        };
        let sandbox = CommandSandbox::new(SandboxMode::Auto, policy, Arc::new(backend()), &kernel);
        let problem = sandbox.problem().unwrap();
        assert!(problem.contains(REASON), "{problem}");
        assert!(problem.contains("readable = [\"/\"]"), "{problem}");
        // No command runs, so nothing is said of the second layer.
        assert_eq!(sandbox.detail(), None);
        let Prepared::Refused(refusal) = sandbox.prepare(&strings(&["true"])) else {
            panic!("a command would run");
        };
        assert!(refusal.screen.contains(REASON), "{}", refusal.screen);
        assert!(refusal.model.contains("readable"), "{}", refusal.model);
    }
}
