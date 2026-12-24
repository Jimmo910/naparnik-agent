//! The command sandbox on the spawn path shared by `run_command` and the checks after edits:
//! [`launch`] asks the session's [`CommandSandbox`] what to start and gives the
//! [`Program`] for [`super::process::run`] (process tree, timeout, output caps stay those of
//! `process`), and the one decision on the child's environment ([`Launch::scrub_env`]): the
//! program's key variables are removed from every command; under the sandbox also the variables
//! the policy hides (sockets of agents, buses and displays outside the sandbox, credentials by
//! name: [`naparnik_core::sandbox::is_hidden_env`], minus `[sandbox] env_pass`) and those the
//! programs of the sandbox must start without; the command gets the latter back inside
//! ([`naparnik_core::sandbox::loader_env`]). A command run
//! without the sandbox (off, unavailable in `auto`, approved `unsandboxed`) keeps them: it can
//! read the same credentials from the user's files anyway.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use naparnik_core::protocol::Event;
use naparnik_core::sandbox::{CommandSandbox, CommandWatch, Prepared, Refusal};
use naparnik_core::tool::ToolContext;
use tokio::task::JoinError;

use super::process::{self, Program};
use crate::{model_text, text};

/// The user is told why a command does not start yet after this time.
const SLOW: Duration = Duration::from_secs(1);

/// What to start, decided before spawning.
#[derive(Debug)]
pub(crate) enum Launch {
    /// The program as before (no sandbox: off, unavailable in `auto`, or approved unsandboxed).
    Plain,
    /// The wrapped argument list (the command under the sandbox), the variables of this
    /// process the command does not inherit there, those the start gets besides
    /// ([`CommandSandbox::launcher_env`]), the session's directory as the command sees
    /// it, and the sandbox's watch of the command ([`Launch::finish`]).
    Wrapped {
        argv: Vec<String>,
        hidden_env: Vec<String>,
        launcher_env: Vec<(String, OsString)>,
        session_dir: Option<PathBuf>,
        watch: Option<CommandWatch>,
    },
    /// Not started: why, for the model and for the screen.
    Refused(Refusal),
}

impl Launch {
    pub(crate) fn is_sandboxed(&self) -> bool {
        matches!(self, Self::Wrapped { .. })
    }

    /// The variables the started process must not inherit (for [`process::Request::scrub_env`]):
    /// [`process::SCRUBBED_ENV`] always, the hidden ones under the sandbox.
    pub(crate) fn scrub_env(&self) -> Vec<&str> {
        let mut names = process::SCRUBBED_ENV.to_vec();
        if let Self::Wrapped { hidden_env, .. } = self {
            names.extend(hidden_env.iter().map(String::as_str));
        }
        names
    }

    /// For [`process::Request::launcher_env`].
    pub(crate) fn launcher_env(&self) -> &[(String, OsString)] {
        match self {
            Self::Wrapped { launcher_env, .. } => launcher_env,
            Self::Plain | Self::Refused(_) => &[],
        }
    }

    /// For [`process::Request::session_dir`].
    pub(crate) fn session_dir(&self) -> Option<&Path> {
        match self {
            Self::Wrapped { session_dir, .. } => session_dir.as_deref(),
            Self::Plain | Self::Refused(_) => None,
        }
    }

    /// The command has ended: the sandbox's notice after a sandboxed one (bwrap: a git
    /// repository it made or changed whose settings run programs,
    /// [`naparnik_core::sandbox::bwrap::repo_watch`]) goes to the screen as [`Event::Warning`];
    /// the model's text is returned, to be appended to the result.
    pub(crate) fn finish(self, ctx: &ToolContext) -> Option<String> {
        let Self::Wrapped {
            watch: Some(watch), ..
        } = self
        else {
            return None;
        };
        let notice = watch.finish()?;
        ctx.emit(Event::Warning {
            message: notice.screen,
        });
        Some(notice.model)
    }
}

/// The variables of this process that what `sandbox` starts must not inherit (also for the MCP
/// servers there).
pub fn hidden_variables(sandbox: &CommandSandbox) -> Vec<String> {
    hidden_env(sandbox, process::env_vars().map(|(name, _)| name))
}

/// The names among `names` that `sandbox` keeps from what it starts. A name that is not
/// UTF-8 cannot match the (ASCII) rules of [`CommandSandbox::hides_env`] by its readable part
/// only and is left as it is.
fn hidden_env(sandbox: &CommandSandbox, names: impl Iterator<Item = OsString>) -> Vec<String> {
    names
        .filter_map(|name| name.into_string().ok())
        .filter(|name| sandbox.hides_env(name))
        .collect()
}

/// What to start for `program` in `ctx`: the call's approved escalation
/// ([`ToolContext::unsandboxed`]) skips the sandbox (and invalidates its cached secrets scan:
/// [`naparnik_core::sandbox::CommandSandbox::files_changed`]); otherwise the session's sandbox
/// decides. The once-per-session warning (`auto`, no sandbox here) goes to the front end as
/// [`Event::Warning`].
pub(crate) async fn launch(ctx: &ToolContext, program: Program<'_>) -> Launch {
    if ctx.unsandboxed {
        // It may change the project in any way: the next sandboxed command scans it again.
        ctx.sandbox.files_changed();
        return Launch::Plain;
    }
    match prepare(ctx, argv_of(program)).await {
        Prepared::Wrapped(argv) => Launch::Wrapped {
            hidden_env: hidden_variables(&ctx.sandbox),
            launcher_env: ctx.sandbox.launcher_env(),
            argv,
            session_dir: ctx.sandbox.session_dir(),
            watch: Some(ctx.sandbox.command_starts()),
        },
        Prepared::Plain { warning } => {
            if let Some(message) = warning {
                ctx.emit(Event::Warning { message });
            }
            Launch::Plain
        }
        Prepared::Refused(refusal) => Launch::Refused(refusal),
    }
}

/// [`naparnik_core::sandbox::CommandSandbox::prepare`] off the async threads: a backend may look
/// through the whole project, and the one of Windows hands out rights to every file the first time.
/// An interrupted call does not wait for the end of that. The work itself goes on: only what was
/// finished is recorded as finished.
async fn prepare(ctx: &ToolContext, argv: Vec<String>) -> Prepared {
    if !ctx.sandbox.is_active() {
        return ctx.sandbox.prepare(&argv);
    }
    let sandbox = Arc::clone(&ctx.sandbox);
    let mut work = tokio::task::spawn_blocking(move || sandbox.prepare(&argv));
    let early = tokio::select! {
        biased;
        done = &mut work => Some(done),
        () = ctx.cancel.cancelled() => return not_prepared(),
        () = tokio::time::sleep(SLOW) => None,
    };
    if let Some(done) = early {
        return done.unwrap_or_else(|e| broken(&e));
    }
    if let Some(message) = ctx.sandbox.slow_text() {
        ctx.emit(Event::Notice {
            message: message.to_owned(),
        });
    }
    tokio::select! {
        biased;
        done = work => done.unwrap_or_else(|e| broken(&e)),
        () = ctx.cancel.cancelled() => not_prepared(),
    }
}

/// The command was interrupted (or the program ends) before the sandbox was ready.
fn not_prepared() -> Prepared {
    Prepared::Refused(Refusal {
        model: model_text::SANDBOX_CUT_SHORT.to_owned(),
        screen: text::SANDBOX_CUT_SHORT.to_owned(),
    })
}

/// The work ended without a result: a panic is an error of ours and not an interruption.
fn broken(error: &JoinError) -> Prepared {
    if !error.is_panic() {
        return not_prepared();
    }
    Prepared::Refused(Refusal {
        model: model_text::SANDBOX_BROKE.to_owned(),
        screen: text::SANDBOX_BROKE.to_owned(),
    })
}

/// The argument list `process` would start for `program` (what a backend wraps): `sh -c
/// <command>` for a shell command on Unix, PowerShell with the same arguments as without the
/// sandbox on Windows.
fn argv_of(program: Program<'_>) -> Vec<String> {
    match program {
        Program::Argv(argv) => argv.to_vec(),
        #[cfg(windows)]
        Program::Shell(command) => std::iter::once("powershell".to_owned())
            .chain(process::powershell_args(command))
            .collect(),
        #[cfg(not(windows))]
        Program::Shell(command) => ["sh", "-c", command].map(str::to_owned).to_vec(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use naparnik_core::config::SandboxMode;
    use naparnik_core::sandbox::{
        Availability, ProbeRunner, SandboxBackend, SandboxError, SandboxPolicy, bwrap::BwrapBackend,
    };
    use tokio::sync::mpsc;

    use super::*;

    /// Wraps into `env SANDBOXED=1 <argv>`: a real program, so the wrapped list can be run.
    #[derive(Debug)]
    pub(crate) struct EnvBackend {
        pub(crate) available: bool,
    }

    impl SandboxBackend for EnvBackend {
        fn name(&self) -> &'static str {
            "env"
        }

        fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
            if self.available {
                Availability::Available
            } else {
                Availability::Unavailable("тест".into())
            }
        }

        fn wrap(
            &self,
            _policy: &SandboxPolicy,
            argv: &[String],
        ) -> Result<Vec<String>, SandboxError> {
            let mut out = vec!["env".to_owned(), "SANDBOXED=1".to_owned()];
            out.extend(argv.iter().cloned());
            Ok(out)
        }
    }

    fn ctx(mode: SandboxMode, available: bool) -> ToolContext {
        let mut ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        ctx.sandbox = Arc::new(CommandSandbox::new(
            mode,
            SandboxPolicy::default(),
            Arc::new(EnvBackend { available }),
            &crate::command::SystemProbeRunner,
        ));
        ctx
    }

    #[tokio::test]
    async fn shell_commands_are_wrapped_as_sh_c() {
        let ctx = ctx(SandboxMode::Auto, true);
        let launch = launch(&ctx, Program::Shell("echo hi")).await;
        let Launch::Wrapped { argv, .. } = &launch else {
            panic!("{launch:?}");
        };
        if cfg!(windows) {
            assert_eq!(argv[2], "powershell");
        } else {
            assert_eq!(argv, &["env", "SANDBOXED=1", "sh", "-c", "echo hi"]);
        }
        assert!(launch.is_sandboxed());
        let check = ["lint".to_owned(), "a b".to_owned()];
        let Launch::Wrapped { argv, .. } = launch_of(&ctx, &check).await else {
            panic!("not wrapped");
        };
        assert_eq!(argv, ["env", "SANDBOXED=1", "lint", "a b"]);
    }

    async fn launch_of(ctx: &ToolContext, argv: &[String]) -> Launch {
        launch(ctx, Program::Argv(argv)).await
    }

    #[tokio::test]
    async fn an_approved_escalation_skips_the_sandbox() {
        let mut ctx = ctx(SandboxMode::Required, false);
        assert!(matches!(
            launch(&ctx, Program::Shell("x")).await,
            Launch::Refused(_)
        ));
        ctx.unsandboxed = true;
        let plain = launch(&ctx, Program::Shell("x")).await;
        assert!(matches!(plain, Launch::Plain));
        let mut ctx = self::ctx(SandboxMode::Auto, true);
        ctx.unsandboxed = true;
        let plain = launch(&ctx, Program::Shell("x")).await;
        assert!(matches!(plain, Launch::Plain));
    }

    /// Under the sandbox the hidden variables of the policy are scrubbed besides the program's
    /// key variables, `env_pass` lets a named one through; without the sandbox only the key
    /// variables are.
    #[test]
    fn hidden_variables_are_scrubbed_only_under_the_sandbox() {
        let policy = SandboxPolicy {
            env_pass: vec!["PASSED_TOKEN".to_owned()],
            ..SandboxPolicy::default()
        };
        let backend = Arc::new(EnvBackend { available: true });
        let runner = &crate::command::SystemProbeRunner;
        let sandbox = CommandSandbox::new(SandboxMode::Auto, policy, backend, runner);
        let names = [
            "PATH",
            "SSH_AUTH_SOCK",
            "DISPLAY",
            "CI_TOKEN",
            "PASSED_TOKEN",
            "AWS_REGION",
            "HOME",
        ]
        .map(OsString::from);
        let hidden = hidden_env(&sandbox, names.into_iter());
        assert_eq!(
            hidden,
            ["SSH_AUTH_SOCK", "DISPLAY", "CI_TOKEN", "AWS_REGION"]
        );
        let wrapped = Launch::Wrapped {
            argv: vec!["true".to_owned()],
            hidden_env: hidden,
            launcher_env: Vec::new(),
            session_dir: None,
            watch: None,
        };
        let scrub = wrapped.scrub_env();
        assert_eq!(scrub[..process::SCRUBBED_ENV.len()], *process::SCRUBBED_ENV);
        assert_eq!(
            scrub[process::SCRUBBED_ENV.len()..],
            ["SSH_AUTH_SOCK", "DISPLAY", "CI_TOKEN", "AWS_REGION"]
        );
        assert_eq!(Launch::Plain.scrub_env(), process::SCRUBBED_ENV);
    }

    /// The start of bwrap has none of the loader's variables; their values go under other names.
    /// Another sandbox leaves them alone.
    #[test]
    fn the_launcher_starts_without_the_variables_of_the_loader() {
        let sandbox_of = |backend: Arc<dyn SandboxBackend>| {
            let runner = &crate::command::SystemProbeRunner;
            CommandSandbox::new(SandboxMode::Off, SandboxPolicy::default(), backend, runner)
        };
        let names = || ["PATH", "LD_PRELOAD", "GCONV_PATH"].map(OsString::from);
        let vars = vec![("LD_PRELOAD".to_owned(), OsString::from("/p/a.so"))];
        let bwrap = BwrapBackend::with_program(None).with_loader_vars(vars);
        let bwrap = sandbox_of(Arc::new(bwrap));
        assert_eq!(
            hidden_env(&bwrap, names().into_iter()),
            ["LD_PRELOAD", "GCONV_PATH"]
        );
        let carried = "NAPARNIK_PASS_LD_PRELOAD".to_owned();
        assert_eq!(bwrap.launcher_env(), [(carried, OsString::from("/p/a.so"))]);
        let other = sandbox_of(Arc::new(EnvBackend { available: true }));
        assert!(hidden_env(&other, names().into_iter()).is_empty());
        assert!(other.launcher_env().is_empty());
    }

    #[tokio::test]
    async fn the_unavailable_warning_is_emitted_once() {
        let mut ctx = ctx(SandboxMode::Auto, false);
        let (tx, mut rx) = mpsc::unbounded_channel();
        ctx.events = Some(tx);
        for _ in 0..3 {
            let plain = launch(&ctx, Program::Shell("x")).await;
            assert!(matches!(plain, Launch::Plain));
        }
        let Ok(Event::Warning { message }) = rx.try_recv() else {
            panic!("no warning");
        };
        assert!(message.contains("тест"), "{message}");
        assert!(rx.try_recv().is_err());
    }

    /// Takes `time` to wrap a command, like the first one in a large project on Windows.
    #[derive(Debug)]
    struct SlowBackend {
        time: Duration,
        ended: AtomicBool,
    }

    impl SandboxBackend for SlowBackend {
        fn name(&self) -> &'static str {
            "slow"
        }

        fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
            Availability::Available
        }

        fn wrap(
            &self,
            _policy: &SandboxPolicy,
            argv: &[String],
        ) -> Result<Vec<String>, SandboxError> {
            std::thread::sleep(self.time);
            self.ended.store(true, Ordering::SeqCst);
            Ok(argv.to_vec())
        }

        fn writes_only(&self) -> bool {
            true
        }
    }

    fn slow(
        millis: u64,
    ) -> (
        ToolContext,
        Arc<SlowBackend>,
        mpsc::UnboundedReceiver<Event>,
    ) {
        let backend = Arc::new(SlowBackend {
            time: Duration::from_millis(millis),
            ended: AtomicBool::new(false),
        });
        let mut ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        ctx.sandbox = Arc::new(CommandSandbox::new(
            SandboxMode::Auto,
            SandboxPolicy::default(),
            Arc::clone(&backend) as Arc<dyn SandboxBackend>,
            &crate::command::SystemProbeRunner,
        ));
        let (tx, rx) = mpsc::unbounded_channel();
        ctx.events = Some(tx);
        (ctx, backend, rx)
    }

    /// One line on the screen when the sandbox takes longer than a second, none when it does not.
    #[tokio::test]
    async fn a_slow_start_is_explained_once() {
        for (millis, lines) in [(0, 0), (1500, 1)] {
            let (ctx, _, mut rx) = slow(millis);
            let started = launch(&ctx, Program::Shell("x")).await;
            assert!(started.is_sandboxed(), "{started:?}");
            let mut shown = Vec::new();
            while let Ok(event) = rx.try_recv() {
                shown.push(event);
            }
            assert_eq!(shown.len(), lines, "{shown:?}");
            assert!(
                shown
                    .iter()
                    .all(|event| matches!(event, Event::Notice { .. })),
                "{shown:?}"
            );
        }
    }

    /// Panics instead of wrapping a command.
    #[derive(Debug)]
    struct BrokenBackend;

    impl SandboxBackend for BrokenBackend {
        fn name(&self) -> &'static str {
            "broken"
        }

        fn probe(&self, _runner: &dyn ProbeRunner) -> Availability {
            Availability::Available
        }

        fn wrap(
            &self,
            _policy: &SandboxPolicy,
            _argv: &[String],
        ) -> Result<Vec<String>, SandboxError> {
            panic!("the panic of the test")
        }
    }

    /// An error of ours does not look like an interruption by the user.
    #[tokio::test]
    async fn a_panic_is_not_called_an_interruption() {
        let mut ctx = ToolContext::new(std::env::temp_dir(), std::env::temp_dir());
        ctx.sandbox = Arc::new(CommandSandbox::new(
            SandboxMode::Auto,
            SandboxPolicy::default(),
            Arc::new(BrokenBackend),
            &crate::command::SystemProbeRunner,
        ));
        let Launch::Refused(refusal) = launch(&ctx, Program::Shell("x")).await else {
            panic!("not refused");
        };
        assert_eq!(refusal.screen, text::SANDBOX_BROKE);
        assert_eq!(refusal.model, model_text::SANDBOX_BROKE);
    }

    /// An interrupted call comes back while the sandbox still works, and starts nothing.
    #[tokio::test]
    async fn an_interrupted_start_does_not_wait() {
        let (ctx, backend, _rx) = slow(1500);
        let cancel = ctx.cancel.clone();
        let (started, ()) = tokio::join!(launch(&ctx, Program::Shell("x")), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            cancel.cancel();
        });
        assert!(matches!(started, Launch::Refused(_)), "{started:?}");
        assert!(!backend.ended.load(Ordering::SeqCst), "it waited");
    }
}
