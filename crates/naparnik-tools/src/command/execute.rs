//! Runs the command of a `run_command` call.
//!
//! The run is one future that owns all it needs ([`drive`]). The call waits for it; dropping it (an
//! interrupted turn) kills the process tree. A command goes to the background by handing this
//! same future to a task of its own ([`attend`]): at once for `background: true`, or in the middle
//! when the user asks ([`Background::move_current`]). From then on the turn has no hold on it: only its
//! [`Job`] stops it, and the end of the runtime.

use std::cell::Cell;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use naparnik_core::background::{Background, Job, NewOutput};
use naparnik_core::protocol::Event;
use naparnik_core::sandbox::BackgroundWatch;
use naparnik_core::tool::{ToolContext, ToolOutput};
use serde_json::Value;

use super::live::{self, JobOutput, LiveOutput};
use super::process::{self, Ending, Finished, Program, Request, RunError};
use super::sandboxed::{self, Launch};
use super::{
    Args, decode_output, denial_hint, kept, model_text, parse_args, status_line, to_output,
    with_notice,
};
use crate::text;

/// How a run ended, with the sandbox's part in it.
struct Done {
    result: Result<Finished, RunError>,
    /// The directory the command ran in.
    cwd: PathBuf,
    sandboxed: bool,
    /// [`Launch::finish`].
    notice: Option<String>,
}

type Work = Pin<Box<dyn Future<Output = Done> + Send>>;

/// `background`: where the command may be left running; `None`: nowhere. `outputs`: where an output
/// too long for the result stays whole; `None`: its middle is lost.
pub(super) async fn execute(
    args: &Value,
    ctx: &ToolContext,
    background: Option<&Background>,
    outputs: Option<&Background>,
) -> ToolOutput {
    let args = match parse_args(args, ctx) {
        Ok(args) => args,
        Err(message) => return ToolOutput::error(message),
    };
    if let Some(refusal) = refusal(&args, ctx, background) {
        return ToolOutput::error(refusal);
    }
    let launch = sandboxed::launch(ctx, Program::Shell(&args.command)).await;
    if let Launch::Refused(refusal) = launch {
        return ToolOutput::error(refusal.model).with_display(refusal.screen);
    }
    let (timeout, in_background) = (args.timeout, args.background);
    let job = Job::new(&args.command, live::now());
    let live = LiveOutput::new(ctx).filter(|_| !in_background);
    let live = live.map(|live| Arc::new(Mutex::new(live)));
    let run = drive(args, launch, ctx.clone(), job.clone(), live.clone());
    let mut work: Work = Box::pin(run);
    if in_background {
        let Some(id) = background.and_then(|list| list.add(&job)) else {
            return ToolOutput::error(model_text::NO_ROOM);
        };
        tokio::spawn(attend(
            work,
            job,
            ctx.clone(),
            ctx.sandbox.background_starts(),
        ));
        return ToolOutput::ok(model_text::started_in_background(id))
            .with_display(text::started_in_background(id));
    }
    let waiting = wait(&mut work, &job, background, ctx);
    let end = live::with_ticks(live.as_deref(), waiting).await;
    if let Some(live) = &live {
        live::lock(live).finish();
    }
    match end {
        End::Done(done) => result(*done, timeout, ctx, &job, outputs),
        End::Moved(id) => {
            let new = job.take_output();
            let output = background.map(|list| new_text(&new, &job, list, ctx));
            let output = output.unwrap_or_default();
            tokio::spawn(attend(
                work,
                job,
                ctx.clone(),
                ctx.sandbox.background_starts(),
            ));
            ToolOutput::ok(model_text::moved_to_background(id, &output))
                .with_display(text::moved_to_background(id))
        }
    }
}

/// Why the command is not run at all.
fn refusal(
    args: &Args,
    ctx: &ToolContext,
    background: Option<&Background>,
) -> Option<&'static str> {
    if args.unsandboxed && !ctx.unsandboxed {
        return Some(model_text::UNSANDBOXED_NOT_APPROVED);
    }
    if !args.background {
        return None;
    }
    match background {
        None => Some(model_text::NO_BACKGROUND),
        Some(list) if !list.has_room() => Some(model_text::NO_ROOM),
        Some(_) => None,
    }
}

/// The run itself, from the start of the process to the end of its tree.
async fn drive(
    args: Args,
    launch: Launch,
    ctx: ToolContext,
    job: Job,
    live: Option<Arc<Mutex<LiveOutput>>>,
) -> Done {
    let program = match &launch {
        Launch::Plain => Program::Shell(&args.command),
        Launch::Wrapped { argv, .. } => Program::Argv(argv),
        // Never gets here; an empty list does not start.
        Launch::Refused(_) => Program::Argv(&[]),
    };
    let scrub_env = launch.scrub_env();
    let request = Request {
        program,
        cwd: &args.cwd,
        timeout: args.timeout,
        max_chars: ctx.limits.max_output_chars,
        scrub_env: &scrub_env,
        launcher_env: launch.launcher_env(),
        session_dir: launch.session_dir(),
        job: Some(&job),
        context: Some(&ctx),
        #[cfg(windows)]
        watch: launch.is_sandboxed().then_some(&ctx),
        streams: None,
    };
    let mut kept = JobOutput::default();
    let mut on_output = |chunk: &[u8]| {
        if let Some(live) = &live {
            live::lock(live).push(chunk);
        }
        kept.push(chunk, &job);
    };
    let result = process::run(request, job.stop_token(), &mut on_output).await;
    kept.finish(&job);
    let sandboxed = launch.is_sandboxed();
    let notice = launch.finish(&ctx);
    #[cfg(windows)]
    let result = result.map(|finished| finished.keep_running(&ctx));
    Done {
        result,
        cwd: args.cwd,
        sandboxed,
        notice,
    }
}

/// What the call got.
enum End {
    Done(Box<Done>),
    /// The user moved the command to the background, under this id.
    Moved(u32),
}

/// Waits for the end of the command or for the user to move it to the background. The turn's
/// interrupt is passed on, so that the output so far still comes.
async fn wait(
    work: &mut Work,
    job: &Job,
    background: Option<&Background>,
    ctx: &ToolContext,
) -> End {
    let foreground = background.map(Background::foreground);
    let mut listening = true;
    loop {
        let asked = async {
            match &foreground {
                Some(foreground) => foreground.asked().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = ctx.cancel.cancelled(), if !job.stop_token().is_cancelled() => {
                job.stop_token().cancel();
            }
            done = &mut *work => return End::Done(Box::new(done)),
            // Not a command that is being stopped: the model would hear that it goes on.
            () = asked, if listening => {
                // The timeout can start stopping the tree during this same select.
                if !job.stop_token().is_cancelled()
                    && let Some(id) = background.and_then(|list| list.add(job))
                {
                    return End::Moved(id);
                }
                listening = false;
            }
        }
    }
}

/// Stays with a background command to its end; the sandbox knows of it until then (`running`).
async fn attend(work: Work, job: Job, ctx: ToolContext, running: BackgroundWatch) {
    let done = work.await;
    drop(running);
    let line = match &done.result {
        Ok(finished) => {
            if done.sandboxed {
                let output = finished
                    .output
                    .render(ctx.limits.max_output_chars, decode_output);
                add_line(&job, denial_hint(&output, finished, &done.cwd, &ctx));
            }
            match &finished.ending {
                Ending::Exited(status) => status_line(*status),
                Ending::TimedOut | Ending::Cancelled => model_text::STOPPED.to_owned(),
            }
        }
        Err(e) => not_run(e),
    };
    add_line(&job, done.notice);
    if let Some(message) = job.finish(&line) {
        ctx.emit(Event::Notice { message });
    }
}

/// A line of ours at the end of the output.
fn add_line(job: &Job, line: Option<String>) {
    if let Some(line) = line {
        job.push(&format!("\n{line}\n"));
    }
}

/// The result of the command `job` the call waited for. With `outputs`, an output that made the
/// result longer than the limit stays there whole.
fn result(
    done: Done,
    timeout: Duration,
    ctx: &ToolContext,
    job: &Job,
    outputs: Option<&Background>,
) -> ToolOutput {
    let finished = match &done.result {
        Ok(finished) => finished,
        Err(e) => return with_notice(ToolOutput::error(not_run(e)), done.notice),
    };
    if finished.children_running {
        ctx.emit(Event::Warning {
            message: text::CHILDREN_RUNNING.to_owned(),
        });
    }
    let max = ctx.limits.max_output_chars;
    let cut = Cell::new(false);
    let body = finished.output.render_with(max, decode_output, |omitted| {
        cut.set(true);
        model_text::omitted_marker(omitted)
    });
    let output = to_output(finished, timeout, &body);
    let hint = if done.sandboxed {
        denial_hint(&output.text, finished, &done.cwd, ctx)
    } else {
        None
    };
    let with_end = |mut output: ToolOutput| {
        if let Some(hint) = &hint {
            output.text.push('\n');
            output.text.push_str(hint);
        }
        with_notice(output, done.notice.clone())
    };
    let output = with_end(output);
    let length = output.text.chars().count();
    match outputs {
        Some(outputs) if cut.get() || length > max => {
            // The engine must not cut again, the marker away: room for all that is not the output.
            let room = max.saturating_sub(length - body.chars().count());
            let body = kept::cut(finished, room, job, outputs);
            with_end(to_output(finished, timeout, &body))
        }
        _ => output,
    }
}

fn not_run(error: &RunError) -> String {
    match error {
        RunError::Pipe(e) => format!("{}: {e}", model_text::PIPE_FAILED),
        RunError::Spawn(e) => format!("{}: {e}", model_text::SPAWN_FAILED),
        RunError::Wait(e) => format!("{}: {e}", model_text::WAIT_FAILED),
    }
}

/// Output of `job` for the model, with what was lost of it, cut to the limit of a result with
/// room for a line in front ([`kept::fit`]).
pub(super) fn new_text(
    new: &NewOutput,
    job: &Job,
    background: &Background,
    ctx: &ToolContext,
) -> String {
    /// Characters for what stands in front of the output.
    const HEAD: usize = 200;
    if new.text.is_empty() {
        return model_text::NO_NEW_OUTPUT.to_owned();
    }
    let max = ctx.limits.max_output_chars.saturating_sub(HEAD);
    kept::fit(new, max, job, background)
}
