//! `naparnik exec <prompt>`: one turn of the engine without an interface.
//!
//! `--output-schema` ([`structured`]): the answer must be a JSON value that fits the schema; up to
//! two more turns without tools repair it ([`turns`]), and stdout of the text mode holds that
//! value alone (the model's text goes to stderr). With `--json` the `turn_completed` of the answer
//! that fits has the field `structured`.
//!
//! Text mode: assistant text to stdout as it streams; tool lines, warnings and the usage line to
//! stderr. `--json`: every engine event as one JSON line on stdout and nothing else there, except
//! [`Event::ToolOutputDelta`]: the live output of a running command is untruncated and only for
//! the TUI; the result comes in `tool_call_finished`.
//! The engine runs without an interface. It rejects denied calls and any call that needs
//! confirmation, including one-time tool approvals under `--yolo`.
//!
//! Exit codes: 0 the turn completed; 1 an error; 2 the turn completed but at least one call was
//! refused ([`EXIT_DENIED`]; refusals of the repair turns do not count); 3 the key's budget
//! ([`EXIT_BUDGET`]: the engine's stop at `budget.stop_percent`, checked before the turn since the
//! budget is fetched first, unless `--ignore-budget`; or a 402 `budget_exceeded` outside uploads); 130
//! interrupted. After a 402/429 from the server the reset time is fetched from `/budget` and printed
//! (best effort). The first Ctrl+C interrupts the turn, the second stops the engine and exits.
//! On Unix SIGTERM and SIGHUP do the latter with codes 143 and 129. 4: the answer does
//! not fit the schema of `--output-schema` ([`EXIT_SCHEMA`]).
//!
//! Sessions: every run writes a journal and keeps the server conversation, so it can be continued
//! with `exec --resume <id>` or `naparnik resume <id>` (`--keep` is a no-op alias of this).
//! `--ephemeral` writes the journal but deletes the conversation on exit; `--no-session` writes
//! no journal and deletes the conversation. A conversation that another session uses too (a
//! `/fork`) is kept. Deleting waits at most [`session::DELETE_TIMEOUT`]. A resumed
//! conversation that is gone on the server ends the run with exit code 1 before anything is sent.
//! Old sessions are removed in the background ([`crate::retention`]); at exit the run waits for
//! that job at most until its cap since the start is over.

mod structured;
mod text;
mod turns;

use std::io::{IsTerminal as _, Read as _, Write as _};
use std::time::Duration;

use anyhow::bail;
use naparnik_core::permissions::Confirmations;
use naparnik_core::protocol::{Event, Op};
use naparnik_mcp::{McpManager, Renewals};
use tokio::sync::{mpsc::UnboundedSender, oneshot, watch};
use tokio::task::JoinSet;

use self::structured::Structured;
use self::turns::Turns;
use crate::cli::{Cli, ExecArgs};
use crate::commands::budget;
use crate::context::Context;
use crate::errors::{EXIT_BUDGET, EXIT_DENIED, EXIT_ERROR, EXIT_INTERRUPTED, EXIT_OK, EXIT_SCHEMA};
use crate::history;
use crate::journal_commands;
use crate::render::Renderer;
use crate::retention::Retention;
use crate::session::{self, Session, Setup, Source};
use crate::signals::{self, Interrupts};
use crate::text as common;

/// How the turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    Completed {
        denied: u32,
    },
    Interrupted,
    Failed,
    /// Refused or stopped for the key's budget.
    Budget,
    /// The answer does not fit the schema of `--output-schema`.
    Mismatch,
}

impl Outcome {
    fn exit_code(self) -> u8 {
        match self {
            Self::Completed { denied: 0 } => EXIT_OK,
            Self::Completed { .. } => EXIT_DENIED,
            Self::Interrupted => EXIT_INTERRUPTED,
            Self::Failed => EXIT_ERROR,
            Self::Budget => EXIT_BUDGET,
            Self::Mismatch => EXIT_SCHEMA,
        }
    }
}

pub(super) async fn run(
    cli: &Cli,
    opts: &ExecArgs,
    task: String,
    termination: &mut Termination,
) -> anyhow::Result<u8> {
    let prompt = Prompt::new(opts, task);
    let args = &opts.session;
    let (ctx, source) = match &opts.resume {
        Some(id) => {
            let locked = history::by_id(&history::data_dir()?, id)?;
            let cwd = history::resume_cwd(args.cwd.as_deref(), &locked.journal);
            let ctx = Context::load_for(cli, cwd.as_deref(), args.trust_project)?;
            history::check_server(&locked.journal, &ctx.config.settings.base_url)?;
            (ctx, Source::Resume(Box::new(locked)))
        }
        None => (
            Context::load_for(cli, args.cwd.as_deref(), args.trust_project)?,
            Source::New {
                journal: !opts.no_session,
            },
        ),
    };
    // The schema is read and checked before the session makes its first request.
    let structured = opts
        .output_schema
        .as_deref()
        .map(Structured::load)
        .transpose()?;
    let mut interrupts = Interrupts::new()?;
    let setup = Setup {
        mode: args.mode,
        max_rounds: args.max_rounds,
        non_interactive: true,
        persist_rules: false,
        ignore_budget: opts.ignore_budget,
        prefetch_budget: true,
        yolo: args.yolo,
    };
    // Ctrl+C while the MCP servers start: return normally. The start ends as it is dropped, and
    // with it the children (`mcp::Starting`); `main` waits for the renewals of sign-ins.
    let mut session = tokio::select! {
        session = session::start(&ctx, setup, source, session::Mcp::Start) => session?,
        () = interrupts.next() => {
            eprintln!("\n{}", common::INTERRUPTED);
            return Ok(EXIT_INTERRUPTED);
        }
    };
    let leave = Leave::of(&ctx, &session);
    let (notify, signal) = oneshot::channel();
    // Dropping the set aborts the watcher on every return, including errors.
    let mut watcher = JoinSet::new();
    termination.listen(&ctx.renewals);
    watcher.spawn(
        leave
            .clone()
            .watch(Interrupts::new()?, termination.clone(), notify),
    );
    tokio::select! {
        biased;
        Ok(code) = signal => {
            watcher.abort_all();
            let wait = (code != i32::from(EXIT_INTERRUPTED)).then_some(&mut interrupts);
            leave.exit(code, wait).await
        }
        result = drive(&ctx, opts, &mut session, prompt, structured, &mut interrupts, &leave) => result,
    }
}

async fn drive(
    ctx: &Context,
    opts: &ExecArgs,
    session: &mut Session,
    mut prompt: Prompt,
    structured: Option<Structured>,
    interrupts: &mut Interrupts,
    leave: &Leave,
) -> anyhow::Result<u8> {
    let retention = session::start_retention(ctx, session);
    let mut out = Output::new(opts.json, session.confirmations, structured.is_some(), ctx);
    let started = tokio::select! {
        started = startup(session, &mut out, &mut prompt, opts) => started,
        () = interrupts.next() => exit_now(leave, interrupts).await,
    };
    if let Err(message) = started.inspect_err(|_| {
        // A resumed conversation has not necessarily passed validation yet.
        if opts.deletes_conversation() && session.resumed_conversation.is_some() {
            let _ = writeln!(std::io::stderr(), "{}", text::EXEC_DELETE_SKIPPED);
        }
    })? {
        out.error(&message);
        let _ = session.handle.ops.send(Op::Shutdown);
        leave.mcp.shutdown().await;
        return Ok(EXIT_ERROR);
    }
    let budget_stop =
        (!opts.ignore_budget).then(|| f64::from(ctx.config.settings.budget.stop_percent.get()));
    let conversation = session.resumed_conversation.clone();
    let mut turns = Turns::new(conversation, structured, budget_stop);
    let outcome = turns
        .run(session, &mut out, interrupts, leave, prompt)
        .await;
    // The reader can close the pipe after the server has created the conversation.
    // Keep the original error but still honor --no-session and --ephemeral.
    if outcome.is_err() && opts.deletes_conversation() {
        tokio::select! {
            () = turns.close_after_error(session) => {}
            () = interrupts.next() => exit_now(leave, interrupts).await,
        }
    } else {
        let _ = session.handle.ops.send(Op::Shutdown);
    }
    wind_down(ctx, opts, session, turns, retention, leave, interrupts).await;
    outcome.map(Outcome::exit_code)
}

/// After the last turn: the reset time, the session and its conversation, the background jobs.
async fn wind_down(
    ctx: &Context,
    opts: &ExecArgs,
    session: &Session,
    turns: Turns,
    retention: Retention,
    leave: &Leave,
    interrupts: &mut Interrupts,
) {
    let Turns {
        conversation,
        reset_time_wanted,
        ..
    } = turns;
    if reset_time_wanted {
        tokio::select! {
            note = budget::reset_note(&session.client) => {
                if let Some(note) = note {
                    let _ = writeln!(std::io::stderr(), "{note}");
                }
            }
            () = interrupts.next() => exit_now(leave, interrupts).await,
        }
    }
    if session.journal_path.is_some() {
        let _ = writeln!(
            std::io::stderr(),
            "{} {}",
            common::SESSION_SAVED,
            session.session_id
        );
    }

    if let Some(conversation) = conversation {
        if !opts.deletes_conversation() {
            let _ = writeln!(std::io::stderr(), "{} {conversation}", text::EXEC_KEPT);
        } else {
            tokio::select! {
                () = journal_commands::delete_unshared(ctx, session, &conversation) => {}
                () = interrupts.next() => exit_now(leave, interrupts).await,
            }
        }
    }
    tokio::select! {
        () = retention.finish() => {}
        () = interrupts.next() => exit_now(leave, interrupts).await,
    }
    tokio::select! {
        () = leave.mcp.shutdown() => {}
        () = interrupts.next() => exit_now(leave, interrupts).await,
    }
}

/// The task of `exec` and the skill of `--skill` / `--params`.
struct Prompt {
    text: String,
    skill: Option<(String, Option<String>)>,
    draft: Option<naparnik_core::engine::AttachmentDraft>,
}

impl Prompt {
    /// `text`: as [`read_prompt`] gave it.
    fn new(opts: &ExecArgs, text: String) -> Self {
        Self {
            text,
            skill: opts.skill.clone().map(|id| (id, opts.params.clone())),
            draft: None,
        }
    }
}

/// Waits for `SessionStarted`, then expands a `.workmate` task ([`crate::workmate::exec_task`]).
/// `Err(message)`: the resumed conversation is gone on the server (the engine's `ResumeFailed`;
/// `exec` does not start a new one), or the task cannot be expanded (nothing is sent).
async fn startup(
    session: &mut Session,
    out: &mut Output,
    prompt: &mut Prompt,
    opts: &ExecArgs,
) -> anyhow::Result<Result<(), String>> {
    if let Err(message) = wait_started(session, out).await? {
        return Ok(Err(message));
    }
    if session.resumed_plan {
        out.event(&Event::Notice {
            message: text::EXEC_RESUMED_PLAN.into(),
        })?;
    }
    let skill = prompt
        .skill
        .as_ref()
        .map(|(id, params)| (id.as_str(), params.as_deref()));
    let expanded = crate::workmate::exec_task(
        &session.workmate,
        &session.handle.skill_tools,
        &prompt.text,
        skill,
    )
    .await;
    match expanded {
        Ok((text, warnings)) => {
            for message in warnings {
                out.event(&Event::Warning { message })?;
            }
            prompt.text = text;
            if !opts.attach.is_empty() {
                let policy = session.handle.policy.borrow().clone();
                let mut uploads = session.uploads.lock().await;
                let task = std::mem::take(&mut prompt.text);
                let launch = std::env::current_dir()?;
                match uploads
                    .prepare_exec(&launch, &opts.attach, task, &policy)
                    .await
                {
                    Ok(draft) => {
                        for (path, file) in opts.attach.iter().zip(&draft.files) {
                            eprintln!(
                                "{}",
                                text::selected(
                                    path.is_relative(),
                                    file.filename(),
                                    file.size_bytes()
                                )
                            );
                        }
                        prompt.draft = Some(draft);
                    }
                    Err(message) => return Ok(Err(message)),
                }
            }
            Ok(Ok(()))
        }
        Err(message) => Ok(Err(message)),
    }
}

/// Waits for `SessionStarted`. `Err(message)`: the resumed conversation is gone on the server
/// (the engine's `ResumeFailed`); `exec` does not start a new one.
async fn wait_started(
    session: &mut Session,
    out: &mut Output,
) -> anyhow::Result<Result<(), String>> {
    loop {
        let Some(event) = session.handle.events.recv().await else {
            bail!(common::ENGINE_GONE);
        };
        if let Event::ResumeFailed {
            conversation_uuid,
            kind,
            message,
        } = &event
        {
            if matches!(out, Output::Json) {
                out.event(&event)?;
            }
            let why = if *kind == naparnik_api::ErrorKind::NotFound {
                text::EXEC_CONVERSATION_DELETED
            } else {
                message
            };
            return Ok(Err(format!(
                "{} ({conversation_uuid}): {why}",
                text::EXEC_RESUME_FAILED
            )));
        }
        out.event(&event)?;
        if let Event::SessionStarted {
            conversation_uuid, ..
        } = &event
            && (conversation_uuid.is_some() || session.resumed_conversation.is_none())
        {
            return Ok(Ok(()));
        }
    }
}

/// The Unix handlers stay installed for the life of the process. Keep the same
/// subscription and its first signal across the handoff to worktree cleanup.
#[derive(Clone, Default)]
pub(super) struct Termination(Option<(watch::Receiver<i32>, Renewals)>);

impl Termination {
    pub(super) fn listen(&mut self, renewals: &Renewals) {
        let signal = signals::terminated();
        let (send, recv) = watch::channel(0);
        self.0 = Some((recv, renewals.clone()));
        tokio::spawn(async move {
            let _ = send.send(signal.await);
        });
    }

    pub(super) async fn wait(&mut self) -> i32 {
        if let Some((recv, _)) = &mut self.0
            && let Ok(code) = recv.wait_for(|code| *code != 0).await
        {
            return *code;
        }
        std::future::pending().await
    }

    /// A late signal can race the wait in main. Give the same renewals time
    /// to store the replacement token before ending the process here too.
    async fn final_code(mut self) -> i32 {
        let code = self.wait().await;
        if let Some((_, renewals)) = self.0 {
            crate::mcp::last_renewals(&renewals, std::future::pending()).await;
        }
        code
    }

    /// The last diagnostic on stderr can block, so keep listening on a separate
    /// task. A signal already seen during cleanup takes precedence over the report
    /// and the ordinary exit code.
    pub(super) async fn finish(self) {
        if let Some((recv, _)) = &self.0 {
            let signalled = *recv.borrow() != 0;
            let exit = tokio::spawn(async move {
                std::process::exit(self.final_code().await);
            });
            if signalled {
                let _ = exit.await;
            }
        }
    }
}

/// What a forced exit releases itself: `process::exit` runs no destructors.
#[derive(Clone)]
struct Leave {
    ops: UnboundedSender<Op>,
    mcp: std::sync::Arc<McpManager>,
    sandbox: std::sync::Arc<naparnik_core::sandbox::CommandSandbox>,
    renewals: Renewals,
}

impl Leave {
    fn of(ctx: &Context, session: &session::Session) -> Self {
        Self {
            ops: session.handle.ops.clone(),
            mcp: std::sync::Arc::clone(&session.mcp),
            sandbox: std::sync::Arc::clone(&session.sandbox),
            renewals: ctx.renewals.clone(),
        }
    }

    /// A blocked write stops the main task polling signals. Another runtime thread can
    /// still hear them. Leave a single Ctrl+C to the normal turn and its cleanup.
    async fn watch(
        self,
        mut interrupts: Interrupts,
        mut termination: Termination,
        notify: oneshot::Sender<i32>,
    ) {
        let code = tokio::select! {
            code = termination.wait() => code,
            () = async {
                interrupts.next().await;
                interrupts.next().await;
            } => i32::from(EXIT_INTERRUPTED),
        };
        if notify.send(code).is_ok() {
            // The main task cancels this fallback as soon as it takes over.
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.exit(code, None).await;
        }
    }

    /// Do not write or flush here: the main task may hold either stream's lock.
    async fn exit(&self, code: i32, wait: Option<&mut Interrupts>) -> ! {
        signals::stop_engine(&self.ops).await;
        self.mcp.kill_now();
        self.sandbox.close();
        if let Some(interrupts) = wait {
            crate::mcp::last_renewals(&self.renewals, interrupts.next()).await;
        }
        std::process::exit(code);
    }
}

/// Only the first press of the run lets a renewal of a sign-in end, until the next one.
async fn exit_now(leave: &Leave, interrupts: &mut Interrupts) -> ! {
    let first = interrupts.presses() == 1;
    if first {
        let _ = writeln!(std::io::stderr(), "\n{}", common::INTERRUPTED);
    }
    leave
        .exit(i32::from(EXIT_INTERRUPTED), first.then_some(interrupts))
        .await
}

/// The prompt argument; `-`: all of the standard input.
pub fn read_prompt(prompt: &str) -> anyhow::Result<String> {
    let text = if prompt == "-" {
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        String::from_utf8(bytes).map_err(|_| anyhow::anyhow!(text::EXEC_STDIN_NOT_UTF8))?
    } else {
        prompt.to_owned()
    };
    if text.trim().is_empty() {
        bail!(text::EXEC_EMPTY_PROMPT);
    }
    Ok(text)
}

/// Where the model's text goes in the text mode.
type AnswerStream = Box<dyn std::io::Write + Send>;

/// Text through the renderer, or JSON lines.
enum Output {
    Text(Box<Renderer<AnswerStream, std::io::Stderr>>),
    Json,
}

impl Output {
    /// `schema`: stdout of the text mode is left for the JSON answer, the model's text goes to
    /// stderr.
    fn new(json: bool, confirmations: Confirmations, schema: bool, ctx: &Context) -> Self {
        if json {
            Self::Json
        } else {
            let answer: AnswerStream = if schema {
                Box::new(std::io::stderr())
            } else {
                Box::new(std::io::stdout())
            };
            Self::Text(Box::new(
                Renderer::new(answer, std::io::stderr())
                    .with_network_hint(ctx.network_hint())
                    .with_dim(std::io::stderr().is_terminal())
                    .with_server_progress(false)
                    .with_confirmations(confirmations),
            ))
        }
    }

    fn event(&mut self, event: &Event) -> anyhow::Result<()> {
        match self {
            Self::Text(renderer) => renderer.event(event)?,
            // Live command output: untruncated, for the TUI only (see the module docs).
            Self::Json if matches!(event, Event::ToolOutputDelta { .. }) => {}
            Self::Json => print_line(&serde_json::to_string(event)?)?,
        }
        Ok(())
    }

    /// The `turn_completed` of a turn whose answer fits the schema. `answer`: its JSON on one
    /// line - alone on stdout in the text mode, the field `structured` of the event line otherwise.
    fn answer(&mut self, event: &Event, answer: &str) -> anyhow::Result<()> {
        match self {
            Self::Text(renderer) => {
                renderer.event(event)?;
                print_line(answer)
            }
            Self::Json => {
                let mut line = serde_json::to_string(event)?;
                // An event is an object with fields: the new one goes before its `}`.
                line.pop();
                print_line(&format!("{line},\"structured\":{answer}}}"))
            }
        }
    }

    fn error(&mut self, message: &str) {
        if let Self::Text(renderer) = self {
            let _ = renderer.close_line();
        }
        eprintln!(
            "{}: {}",
            common::ERROR,
            naparnik_core::display::sanitize(message)
        );
    }
}

/// One line on stdout, at once.
fn print_line(line: &str) -> anyhow::Result<()> {
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{line}")?;
    stdout.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt as _;

    use super::*;

    #[tokio::test]
    async fn late_termination_waits_for_the_sign_in_renewal() -> anyhow::Result<()> {
        for (code, during_check) in [(143, true), (129, false)] {
            let setup = crate::mcp::held_renewal();
            let (renewals, release) =
                tokio::time::timeout(Duration::from_secs(30), setup).await??;
            let (send, recv) = watch::channel(0);
            let mut termination = Termination(Some((recv, renewals.clone())));
            let limit = Duration::from_secs(5);
            if during_check {
                send.send(code)?;
                assert_eq!(tokio::time::timeout(limit, termination.wait()).await?, code);
            }
            let mut exit = std::pin::pin!(termination.final_code());
            if !during_check {
                assert!(exit.as_mut().now_or_never().is_none());
                send.send(code)?;
            }
            drop(send);
            // The signal is known but the server still holds the new token.
            assert!(exit.as_mut().now_or_never().is_none());
            release();
            assert_eq!(tokio::time::timeout(limit, exit).await?, code);
            assert!(crate::mcp::last_renewals(&renewals, std::future::ready(())).await);
        }
        Ok(())
    }

    #[test]
    fn exit_codes() {
        assert_eq!(Outcome::Completed { denied: 0 }.exit_code(), 0);
        assert_eq!(Outcome::Completed { denied: 1 }.exit_code(), 2);
        assert_eq!(Outcome::Interrupted.exit_code(), 130);
        assert_eq!(Outcome::Failed.exit_code(), 1);
        assert_eq!(Outcome::Budget.exit_code(), 3);
        assert_eq!(Outcome::Mismatch.exit_code(), 4);
    }
}
