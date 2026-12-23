//! The trial starts of [`SeatbeltBackend`] at the start of a session. One that fails at once makes
//! the sandbox unavailable. One that does not end in time does not show that `sandbox-exec` is
//! broken: the sandbox stays available and every command is refused
//! ([`SandboxError::StartHangs`]), since "unavailable" would mean no isolation in mode `auto`.

use std::io;
use std::sync::PoisonError;

use super::{PROBE_REASON_CHARS, SeatbeltBackend, profile};
use crate::sandbox::{Availability, ProbeRunner, SandboxError, SandboxPolicy, probe_failure};
use crate::text;

/// Why a trial start did not work, in both cases with the reason.
#[derive(Debug)]
pub(super) enum Failed {
    /// It did not end in time.
    Hung(String),
    /// It ended without success, or the program did not start.
    AtOnce(String),
}

/// Starts `argv`; the error output of a failure goes through `clean`.
pub(super) fn start(
    argv: &[String],
    clean: fn(&str) -> String,
    runner: &dyn ProbeRunner,
) -> Result<(), Failed> {
    let output = runner.run(argv);
    let is_late = |e: &io::Error| e.kind() == io::ErrorKind::TimedOut;
    let hung = output.as_ref().is_err_and(is_late);
    probe_failure(output, clean, PROBE_REASON_CHARS).map_err(|why| {
        if hung {
            Failed::Hung(why)
        } else {
            Failed::AtOnce(why)
        }
    })
}

impl SeatbeltBackend {
    /// The plain start, then one under the session's profile; no start after the first that fails
    /// or hangs.
    pub(super) fn trial_starts(
        &self,
        policy: &SandboxPolicy,
        runner: &dyn ProbeRunner,
    ) -> Availability {
        *self.hung.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if let Err(failed) = self.plain_start(runner) {
            return self.after(failed, text::SEATBELT_PROBE_FAILED);
        }
        let Ok(profile) = profile(policy) else {
            return Availability::Available;
        };
        match self.run_profile(profile, runner) {
            Ok(()) => Availability::Available,
            Err(failed) => self.after(failed, text::SEATBELT_PROFILE_REJECTED),
        }
    }

    /// What a failed trial start means; `what` names the one that failed at once.
    fn after(&self, failed: Failed, what: &str) -> Availability {
        match failed {
            Failed::Hung(why) => {
                *self.hung.lock().unwrap_or_else(PoisonError::into_inner) = Some(why);
                Availability::Available
            }
            Failed::AtOnce(why) => Availability::Unavailable(format!("{what}: {why}")),
        }
    }

    /// The refusal of every command once a trial start did not end in time.
    pub(super) fn refuse_hung(&self) -> Result<(), SandboxError> {
        let hung = self.hung.lock().unwrap_or_else(PoisonError::into_inner);
        hung.clone()
            .map_or(Ok(()), |why| Err(SandboxError::StartHangs(why)))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;

    use super::*;
    use crate::config::SandboxMode;
    use crate::sandbox::{
        CommandSandbox, Prepared, ProbeOutput, Reads, SandboxBackend, SandboxState,
    };

    const REASON: &str = "no answer in time";
    const STATUS: &str = "exit status: 65";
    const WAY_OUT: &str = "mode = \"off\"";

    /// Every start succeeds but the one number `at` (from 0), which hangs or fails at once.
    struct Stub {
        starts: Cell<usize>,
        at: usize,
        hangs: bool,
    }

    impl Stub {
        fn new(at: usize, hangs: bool) -> Self {
            Self {
                starts: Cell::new(0),
                at,
                hangs,
            }
        }
    }

    impl ProbeRunner for Stub {
        fn run(&self, _argv: &[String]) -> io::Result<ProbeOutput> {
            let fails = self.starts.replace(self.starts.get() + 1) == self.at;
            if fails && self.hangs {
                return Err(io::Error::new(io::ErrorKind::TimedOut, REASON));
            }
            Ok(ProbeOutput {
                success: !fails,
                status: STATUS.to_owned(),
                stderr: String::new(),
            })
        }
    }

    /// The sandbox of a session whose trial starts `stub` runs: no real `sandbox-exec` (the test's
    /// own file stands for it), and a policy that makes a profile on every system.
    fn session(mode: SandboxMode, stub: &Stub) -> CommandSandbox {
        let backend = SeatbeltBackend {
            program: std::env::current_exe().unwrap().display().to_string(),
            ..SeatbeltBackend::default()
        };
        let policy = SandboxPolicy {
            project_root: std::env::temp_dir(),
            ..SandboxPolicy::default()
        };
        let backend: Arc<dyn SandboxBackend> = Arc::new(backend);
        CommandSandbox::new(mode, policy, backend, stub)
    }

    fn command() -> [String; 1] {
        ["true".to_owned()]
    }

    #[test]
    fn a_start_that_does_not_end_refuses_every_command() {
        for mode in [SandboxMode::Auto, SandboxMode::Required] {
            for at in [0, 1] {
                let stub = Stub::new(at, true);
                let sandbox = session(mode, &stub);
                assert_eq!(stub.starts.get(), at + 1, "a start after the one that hung");
                assert_eq!(sandbox.state(), SandboxState::Active);
                let problem = sandbox.problem().unwrap();
                for part in [REASON, WAY_OUT] {
                    assert!(problem.contains(part), "{problem}");
                }
                assert_eq!(sandbox.start_warnings(), [problem]);
                let Prepared::Refused(refusal) = sandbox.prepare(&command()) else {
                    panic!("a command would run");
                };
                assert!(refusal.screen.contains(REASON), "{}", refusal.screen);
                assert!(refusal.model.contains(WAY_OUT), "{}", refusal.model);
                let facts = sandbox.preamble().unwrap();
                let why = crate::model_text::SANDBOX_START_HANGS;
                assert_eq!(facts.reads, Reads::NoCommandRuns(why));
                let preamble = crate::model_text::preamble_sandbox(facts, true);
                assert!(preamble.contains(why), "{preamble}");
                assert!(!preamble.contains("unsandboxed"), "{preamble}");
            }
        }
    }

    #[test]
    fn a_start_that_fails_at_once_makes_the_sandbox_unavailable() {
        for at in [0, 1] {
            let stub = Stub::new(at, false);
            let sandbox = session(SandboxMode::Auto, &stub);
            let state = sandbox.state();
            assert!(
                matches!(&state, SandboxState::Unavailable(why) if why.contains(STATUS)),
                "{state:?}"
            );
            assert_eq!(sandbox.start_warnings(), Vec::<String>::new());
            assert_eq!(sandbox.preamble(), None);
            let plain = sandbox.prepare(&command());
            assert!(
                matches!(plain, Prepared::Plain { warning: Some(_) }),
                "{plain:?}"
            );
        }
    }

    #[test]
    fn starts_that_succeed_leave_the_sandbox_working() {
        let stub = Stub::new(usize::MAX, false);
        let sandbox = session(SandboxMode::Auto, &stub);
        assert_eq!(stub.starts.get(), 2);
        assert_eq!(sandbox.problem(), None);
        assert_eq!(sandbox.start_warnings(), Vec::<String>::new());
        assert_eq!(sandbox.preamble().unwrap().reads, Reads::Everything);
        let wrapped = sandbox.prepare(&command());
        assert!(matches!(wrapped, Prepared::Wrapped(_)), "{wrapped:?}");
    }
}
