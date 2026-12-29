//! Running one check after an edit: a program with its argument list, in its own process tree,
//! with the same scrubbed environment, timeout handling and tree kill as `run_command`. Hooks
//! start their programs the same way ([`execute`]).

use std::path::Path;
use std::time::Duration;

use naparnik_core::sandbox::Refusal;
use naparnik_core::tool::ToolContext;

use super::process::{self, Ending, Finished, Program, Request, RunError, Streams};
use super::sandboxed::{self, Launch};
use super::{denial_hint, output, status_line};
use crate::{model_text, text};

/// How a check run ended, for the activity line and the model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckRun {
    /// The first line for the model: `exit code: N`, or why there is none (English).
    pub(crate) head: String,
    /// The same line for the screen (Russian when there is no exit code).
    pub(crate) shown_head: String,
    /// Merged stdout and stderr, capped at the check's `max_output`.
    pub(crate) output: String,
    /// For the model: the sandbox hint of `run_command` ([`denial_hint`]).
    pub(crate) hint: Option<String>,
}

/// A program that ran to an end, one way or another.
pub(crate) struct Ran {
    pub(crate) finished: Finished,
    pub(crate) sandboxed: bool,
}

/// Why a program did not run to an end.
pub(crate) enum Failure {
    /// The sandbox is required and not available.
    Refused(Refusal),
    Start(RunError),
}

/// Runs `argv` in `cwd` until it exits, `timeout` fires or `ctx.cancel` is triggered, under the
/// session's sandbox (`ctx.sandbox`); with the sandbox's notice for the model after it.
pub(crate) async fn execute(
    argv: &[String],
    cwd: &Path,
    timeout: Duration,
    max_chars: usize,
    streams: Option<Streams<'_>>,
    ctx: &ToolContext,
) -> (Result<Ran, Failure>, Option<String>) {
    let launch = sandboxed::launch(ctx, Program::Argv(argv)).await;
    let program = match &launch {
        Launch::Plain => Program::Argv(argv),
        Launch::Wrapped { argv: wrapped, .. } => Program::Argv(wrapped),
        Launch::Refused(refusal) => return (Err(Failure::Refused(refusal.clone())), None),
    };
    let scrub_env = launch.scrub_env();
    let request = Request {
        program,
        cwd,
        timeout,
        max_chars,
        scrub_env: &scrub_env,
        launcher_env: launch.launcher_env(),
        session_dir: launch.session_dir(),
        job: None,
        context: Some(ctx),
        #[cfg(windows)]
        watch: None,
        streams,
    };
    let result = process::run(request, &ctx.cancel, &mut |_| {}).await;
    let sandboxed = launch.is_sandboxed();
    // Its warning for the screen is shown by `finish`.
    let notice = launch.finish(ctx);
    let ran = result.map(|finished| Ran {
        finished,
        sandboxed,
    });
    (ran.map_err(Failure::Start), notice)
}

/// Runs the check `argv` ([`execute`]; a refusal of the sandbox is the check's head line).
pub(crate) async fn run(
    argv: &[String],
    cwd: &Path,
    timeout: Duration,
    max_chars: usize,
    ctx: &ToolContext,
) -> CheckRun {
    let (result, notice) = execute(argv, cwd, timeout, max_chars, None, ctx).await;
    // The sandbox's notice reaches the model at the end of the head line.
    let notice = notice.map(|model| format!("\n{model}")).unwrap_or_default();
    let Ran {
        finished,
        sandboxed,
    } = match result {
        Ok(ran) => ran,
        Err(Failure::Refused(refusal)) => {
            return CheckRun {
                head: refusal.model,
                shown_head: refusal.screen,
                output: String::new(),
                hint: None,
            };
        }
        Err(Failure::Start(RunError::Pipe(e) | RunError::Spawn(e) | RunError::Wait(e))) => {
            return CheckRun {
                head: format!("{}: {e}{notice}", model_text::CHECK_SPAWN_FAILED),
                shown_head: format!("{}: {e}", text::CHECK_SPAWN_FAILED),
                output: String::new(),
                hint: None,
            };
        }
    };
    let secs = timeout.as_secs().max(1);
    let (head, shown_head) = match &finished.ending {
        Ending::Exited(status) => (status_line(*status), status_line(*status)),
        Ending::TimedOut => (
            model_text::check_timed_out_line(secs),
            text::check_timed_out_line(secs),
        ),
        Ending::Cancelled => (
            model_text::CHECK_CANCELLED_LINE.to_owned(),
            text::CHECK_CANCELLED_LINE.to_owned(),
        ),
    };
    let output = finished.output.render(max_chars, output::decode);
    let hint = sandboxed
        .then(|| denial_hint(&output, &finished, cwd, ctx))
        .flatten();
    CheckRun {
        head: head + &notice,
        shown_head,
        output,
        hint,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Arc;

    use naparnik_core::config::SandboxMode;
    use naparnik_core::sandbox::{CommandSandbox, SandboxPolicy};

    use super::super::sandboxed::tests::EnvBackend;
    use super::*;

    fn ctx(dir: &Path, mode: SandboxMode, available: bool) -> ToolContext {
        let mut c = ToolContext::new(dir.to_path_buf(), dir.to_path_buf());
        c.sandbox = Arc::new(CommandSandbox::new(
            mode,
            SandboxPolicy::default(),
            Arc::new(EnvBackend { available }),
            &crate::command::SystemProbeRunner,
        ));
        c
    }

    /// Checks go through the same sandbox as `run_command`: wrapped when it is active, refused
    /// (nothing started, the refusal is the head line) when it is required and unavailable.
    #[tokio::test]
    async fn checks_run_under_the_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let argv = ["sh", "-c", "printenv SANDBOXED; touch made"].map(String::from);
        let run_in = |c: ToolContext| {
            let argv = argv.clone();
            let dir = dir.path().to_path_buf();
            async move { run(&argv, &dir, Duration::from_secs(10), 1000, &c).await }
        };
        let done = run_in(ctx(dir.path(), SandboxMode::Required, false)).await;
        // The model gets the English refusal, the screen the Russian one.
        assert!(done.head.contains("\"required\""), "{done:?}");
        assert!(done.head.starts_with("the command was not run"), "{done:?}");
        assert!(
            done.shown_head.starts_with("команда не запущена"),
            "{done:?}"
        );
        assert!(done.output.is_empty());
        assert!(!dir.path().join("made").exists());

        let done = run_in(ctx(dir.path(), SandboxMode::Auto, true)).await;
        assert_eq!(
            done,
            CheckRun {
                head: "exit code: 0".into(),
                shown_head: "exit code: 0".into(),
                output: "1\n".into(),
                hint: None
            }
        );
        assert!(dir.path().join("made").exists());
    }
}
