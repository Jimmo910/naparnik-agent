//! The dialogue in the terminal UI (`naparnik-tui`): the same session setup as the line REPL
//! (`repl.rs`), then the TUI's event loop until the user quits; the engine is shut down after.
//!
//! The trust dialog runs before starting the session or any servers.
//!
//! Slash commands that need more than the engine are served by [`Host`] on a task of its own.
//! The project's files for the input field's `@` completion are listed on a blocking thread
//! and sent to the app as [`HostReply::Files`].
//! `/resume` ends the TUI's loop with the chosen session; it is switched to here as in the line
//! REPL (retention protection, server check, a new engine on its journal, the old one shut
//! down, the recap added) and the loop runs again with the same terminal and app. The input field's history
//! (Up, Ctrl+R) is the project's history file ([`crate::field`]); the messages of a resumed
//! session are added to it as the newest.

use std::path::{Path, PathBuf};
use std::time::Duration;

use naparnik_core::config::{EnvSource as _, SystemEnv};
use naparnik_core::loops::LoopLimits;
use naparnik_core::permissions::{PathGuard, PermissionPolicy, mode_label, shown_root};
use naparnik_core::session::{Journal, LockError};
use naparnik_tui::host::{HostReply, HostRequest, ResumeEntry};
use naparnik_tui::input::{FileIndex, scan_files};
use naparnik_tui::notify::Notifier;
use naparnik_tui::stall::STALL_LOG_ENV;
use naparnik_tui::terminal::{
    AdaptiveTerminal, HostIo, await_removals, replay_transcript, with_notice,
};
use naparnik_tui::{App, Exit, TuiOptions};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::tui_host::Host;
use crate::retention::Retention;

use crate::cli::SessionArgs;
use crate::context::Context;
use crate::errors::{EXIT_INTERRUPTED, EXIT_OK, with_advice};
use crate::history;
use crate::session::{self, Session, Setup, Source};
use crate::signals::Interrupts;
use crate::text;

pub async fn run(
    mut ctx: Context,
    journal: Option<history::Locked>,
    args: &SessionArgs,
    mut interrupts: Interrupts,
) -> anyhow::Result<u8> {
    let warnings_before_trust = ctx.config.warnings.len();
    if !ask_trust(&mut ctx).await? {
        return Ok(EXIT_OK);
    }
    ctx.print_warnings();
    let setup = Setup {
        mode: args.mode,
        max_rounds: args.max_rounds,
        non_interactive: false,
        persist_rules: true,
        ignore_budget: false,
        prefetch_budget: false,
        yolo: args.yolo,
    };
    let recap = journal.as_ref().map(|l| history::recap_text(&l.journal));
    let sent = journal.as_ref().map(|l| sent_messages(&l.journal));
    let source = match journal {
        Some(locked) => Source::Resume(Box::new(locked)),
        None => Source::New { journal: true },
    };
    // Ctrl+C while the MCP servers start (the TUI is not up yet, so it is a signal): return
    // normally as `exec` does, instead of dying by the default action and leaving the children
    // behind.
    let notice = crate::mcp::starting_text(&ctx);
    let start = session::start(&ctx, setup, source, session::Mcp::Start);
    let mut session = tokio::select! {
        biased;
        () = interrupts.next() => {
            eprintln!("\n{}", text::INTERRUPTED);
            return Ok(EXIT_INTERRUPTED);
        }
        session = with_notice(&notice, start) => session?,
    };
    let retention = session::start_retention(&ctx, &session);
    let mode = session.mode;
    let mut options = TuiOptions::from_env(mode, ctx.config.project_trusted);
    options.confirmations = session.confirmations;
    let mut app = configured_app(&ctx, options);
    app.set_startup_header(
        &format!("Naparnik v{}", naparnik_core::VERSION),
        text::STARTUP_PROVIDER,
        &mode_label(mode, session.confirmations),
        &crate::copy::place(&ctx),
    );
    startup_notices(&ctx, &mut app, warnings_before_trust);
    if let Some(recap) = recap {
        app.append_transcript_text(&session.terminal_recap(recap));
    }
    let loops = LoopLimits::from(&ctx.config.settings.loops);
    let stop_percent = ctx.config.settings.budget.stop_percent.get();
    app.set_loops(loops, stop_percent, session.loop_pace.clone());
    app.set_queue(session.handle.queue.clone());
    app.set_background(session.background.clone());
    app.set_workmate(std::sync::Arc::clone(&session.workmate));
    crate::field::load_history(&ctx, &mut app);
    if let Some(sent) = sent {
        app.input.resume_history(sent);
    }
    let stall_log = stall_log_path();
    let log = stall_log.as_deref();
    let result = run_terminal(&ctx, setup, &retention, &mut session, &mut app, log).await;
    if let Some(warning) = app.input.finish_history() {
        app.append_transcript_text(warning);
    }
    let saved = result.is_err() && session.journal_path.is_some();
    let result = session
        .close_with_replay(|| {
            app.prepare_transcript();
            finish_with_replay(&interrupts, result, || replay_transcript(&app))
        })
        .await;
    if saved {
        eprintln!("{} {}", text::SESSION_SAVED, session.session_id);
    }
    retention.finish().await;
    result
}

fn startup_notices(ctx: &Context, app: &mut App, warnings_before_trust: usize) {
    super::look::apply(ctx, app);
    // A refusal keeps the original configuration and appends a warning if saving failed.
    // Accepting reloads the configuration and replaces its warning list.
    if !ctx.config.project_trusted {
        for warning in ctx.config.warnings.iter().skip(warnings_before_trust) {
            app.append_transcript_text(&format!("{}: {warning}", text::WARNING));
        }
    }
    if let Some(line) = crate::proxy::start_line(&ctx.proxy, &ctx.config.settings.base_url) {
        app.append_transcript_text(&line);
    }
}

fn configured_app(ctx: &Context, options: TuiOptions) -> App {
    let mut app = session_app(options);
    app.set_network_hint(ctx.network_hint());
    app.set_mouse(ctx.config.settings.tui.mouse);
    app
}

/// The app of a session: on the adaptive screen, its errors with what to do about them.
fn session_app(options: TuiOptions) -> App {
    let mut app = options.app();
    app.set_adaptive_screen(true);
    app.set_event_wording(with_advice);
    app
}

/// The alternate screen is gone on a returned result. Replay once, without
/// masking an earlier terminal/engine error or changing an interrupt's status.
/// Keep the startup listener through shutdown. Once raw mode ends, Windows runs
/// the default Ctrl+C handler if Tokio has no receivers left.
fn finish_with_replay(
    _interrupts: &Interrupts,
    result: anyhow::Result<u8>,
    replay: impl FnOnce() -> std::io::Result<()>,
) -> anyhow::Result<u8> {
    let replayed = replay();
    if matches!(result, Ok(EXIT_OK)) {
        replayed?;
    }
    result
}

/// How long leaving the screen waits for a batch of deletions or logouts.
const EXIT_WAIT: Duration = Duration::from_secs(10);

/// A confirmed deletion is not dropped with the host: quitting and switching wait for its end,
/// and say which one is not confirmed in time.
async fn finish_removals(
    terminal: &mut AdaptiveTerminal,
    app: &mut App,
    replies: &mut UnboundedReceiver<HostReply>,
) {
    if !app.removal_pending() {
        return;
    }
    app.append_transcript_text(text::REMOVAL_WAITING);
    // Only a notice: a screen that cannot be drawn does not stop the waiting.
    let _ = terminal.redraw(app);
    let unconfirmed = await_removals(app, replies, EXIT_WAIT).await;
    for journal in unconfirmed {
        let id = journal.file_stem().unwrap_or_default().to_string_lossy();
        app.append_transcript_text(&format!("{} {id}", text::REMOVAL_UNCONFIRMED));
    }
}

/// Leave the screen as soon as all requested logouts have answered.
pub(super) async fn wait_logouts(
    mut pending: Vec<String>,
    requests: UnboundedSender<HostRequest>,
    mut replies: UnboundedReceiver<HostReply>,
    host: &mut JoinHandle<()>,
    limit: Duration,
    interrupt: impl Future<Output = ()>,
) -> (Vec<String>, bool) {
    let mut lines = Vec::new();
    let collect = async {
        while !pending.is_empty() {
            let Some(reply) = replies.recv().await else {
                break;
            };
            if let HostReply::SignOutEnded { server, end } = reply
                && let Some(index) = pending.iter().position(|name| name == &server)
            {
                pending.remove(index);
                lines.push(end.unwrap_or_else(|why| format!("{}: {why}", text::ERROR)));
            }
        }
        finish_host(requests, replies, host).await;
    };
    let interrupted = tokio::select! {
        biased;
        _ = tokio::time::timeout(limit, collect) => false,
        () = interrupt => true,
    };
    lines.extend(
        pending
            .iter()
            .map(|server| crate::mcp::logout_unconfirmed(server)),
    );
    (lines, interrupted)
}

async fn finish_logouts(
    terminal: &mut AdaptiveTerminal,
    app: &mut App,
    requests: UnboundedSender<HostRequest>,
    replies: UnboundedReceiver<HostReply>,
    mut host: JoinHandle<()>,
) -> bool {
    let pending = app.take_logouts();
    if pending.is_empty() {
        return false;
    }
    app.append_transcript_text(crate::mcp::LOGOUT_WAITING);
    app.follow_transcript_tail();
    let _ = terminal.redraw(app);
    let (lines, interrupted) = wait_logouts(
        pending,
        requests,
        replies,
        &mut host,
        EXIT_WAIT,
        terminal.wait_for_interrupt(),
    )
    .await;
    for line in lines {
        app.append_transcript_text(&line);
    }
    let _ = terminal.redraw(app);
    interrupted
}

/// Close the channels and join the host, including queued logouts.
pub(super) async fn finish_host(
    requests: UnboundedSender<HostRequest>,
    replies: UnboundedReceiver<HostReply>,
    host: impl Future<Output = Result<(), tokio::task::JoinError>>,
) {
    drop(replies);
    drop(requests);
    let _ = host.await;
}

/// Keep one screen alive while replacing sessions; leaving it restores the shell before replay.
async fn run_terminal(
    ctx: &Context,
    setup: Setup,
    retention: &Retention,
    session: &mut Session,
    app: &mut App,
    log: Option<&std::path::Path>,
) -> anyhow::Result<u8> {
    let mut terminal = AdaptiveTerminal::start(app)?;
    let notify = ctx.config.settings.tui.notify;
    terminal.notify(Notifier::new(notify, &SystemEnv, &ctx.config.project_root));
    loop {
        let (requests, request_rx) = unbounded_channel();
        let (reply_tx, mut replies) = unbounded_channel();
        let policy = session.handle.policy.clone();
        let files = send_files(ctx.config.project_root.clone(), policy, reply_tx.clone());
        let host = Host::new(ctx, session);
        let closing = host.closing.clone();
        // What has changed since the app was made; the host tells of the changes from here on.
        let _ = reply_tx.send(HostReply::OffersChanged);
        let host = tokio::spawn(host.serve(request_rx, reply_tx));
        let exit = run_screen(&mut terminal, session, &requests, &mut replies, app, log).await;
        files.abort();
        finish_removals(&mut terminal, app, &mut replies).await;
        closing.send_replace(true);
        if finish_logouts(&mut terminal, app, requests, replies, host).await {
            break Ok(EXIT_INTERRUPTED);
        }
        match exit {
            Ok(Exit::Resume(entry)) => {
                // A `/fork` goes on in the mode it was made in.
                let mode = app.take_fork_mode().or(setup.mode);
                let setup = Setup { mode, ..setup };
                let next = tokio::select! {
                    result = open_next(ctx, setup, retention, session, &entry, app) => result?,
                    () = terminal.wait_for_interrupt() => break Ok(EXIT_INTERRUPTED),
                };
                let switched = next.is_some();
                if let Some(next) = next {
                    // Once shutdown begins, a second interrupt must not drop the old session.
                    switch(session, next, app, &mut terminal).await;
                }
                finish_resume(ctx, app, session, switched);
            }
            Ok(Exit::Quit | Exit::Edit(_) | Exit::EditFile(_)) => break Ok(EXIT_OK),
            Err(e) => break Err(e.into()),
        }
    }
}

fn finish_resume(ctx: &Context, app: &mut App, session: &Session, switched: bool) {
    app.host_replaced();
    if !switched {
        return;
    }
    app.status.mode = session.mode;
    app.status.context_percent = None;
    let loops = LoopLimits::from(&ctx.config.settings.loops);
    let stop_percent = ctx.config.settings.budget.stop_percent.get();
    app.set_loops(loops, stop_percent, session.loop_pace.clone());
    app.set_queue(session.handle.queue.clone());
    app.set_background(session.background.clone());
    app.set_workmate(std::sync::Arc::clone(&session.workmate));
}

/// The TUI's loop until it ends for good: the external editor is served on the way, while the
/// host keeps serving what was asked before it.
async fn run_screen(
    terminal: &mut AdaptiveTerminal,
    session: &mut Session,
    requests: &UnboundedSender<HostRequest>,
    replies: &mut UnboundedReceiver<HostReply>,
    app: &mut App,
    log: Option<&std::path::Path>,
) -> std::io::Result<Exit> {
    let ops = session.handle.ops.clone();
    loop {
        let io = HostIo {
            requests,
            replies: &mut *replies,
        };
        let events = &mut session.handle.events;
        match terminal.run(&ops, events, io, app, log).await? {
            Exit::Edit(text) => crate::field::edit_field(terminal, app, &text)?,
            Exit::EditFile(path) => crate::field::edit_file(terminal, app, &path)?,
            exit => return Ok(exit),
        }
    }
}

/// Lists the project's files on a blocking thread and sends them to the app; again when a
/// directory is added to the project (`policy` knows them, and what is protected).
fn send_files(
    root: PathBuf,
    mut policy: watch::Receiver<PermissionPolicy>,
    tx: UnboundedSender<HostReply>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut listed: Option<Vec<PathBuf>> = None;
        loop {
            let guard = policy.borrow_and_update().guard().clone();
            let added = guard.extra_roots().to_vec();
            if listed.as_ref() != Some(&added) {
                let root = root.clone();
                let scan = tokio::task::spawn_blocking(move || project_files(&root, &guard));
                if let Ok(index) = scan.await {
                    let _ = tx.send(HostReply::Files(index));
                }
                listed = Some(added);
            }
            if policy.changed().await.is_err() {
                return;
            }
        }
    })
}

/// The files of the project by their relative paths and those of the added directories by their
/// absolute ones, without what `guard` protects.
fn project_files(root: &Path, guard: &PathGuard) -> FileIndex {
    let mut index = scan_files(root, guard);
    for dir in guard.extra_roots() {
        let found = scan_files(dir, &guard.for_root(dir));
        let dir = shown_root(dir);
        for file in &found.paths {
            index.push(format!("{dir}/{file}"));
        }
        index.truncated |= found.truncated;
    }
    index
}

/// The diagnostic log of a TUI that stops ticking (`naparnik_tui::stall`): off unless the
/// variable names a file.
fn stall_log_path() -> Option<PathBuf> {
    SystemEnv
        .var(STALL_LOG_ENV)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The messages the user sent in a journal, oldest first: the input field's history on resume.
fn sent_messages(journal: &Journal) -> Vec<String> {
    journal
        .user_messages()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

struct Next {
    session: Session,
    recap: String,
    sent: Vec<String>,
}

/// Dropping the wait on interrupt leaves the worker to release the lock when it finishes.
async fn open_for_switch(path: &Path) -> anyhow::Result<(history::Locked, String, Vec<String>)> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let locked = history::open(&path)?;
        let recap = history::recap_text(&locked.journal);
        let sent = sent_messages(&locked.journal);
        Ok((locked, recap, sent))
    })
    .await?
}

/// On a recoverable error the current session remains usable.
async fn open_next(
    ctx: &Context,
    setup: Setup,
    retention: &Retention,
    session: &mut Session,
    entry: &ResumeEntry,
    app: &mut App,
) -> anyhow::Result<Option<Next>> {
    if !retention.protect(&entry.session_id) {
        app.append_transcript_text(text::REPL_RESUME_REMOVED);
        return Ok(None);
    }
    let (locked, recap, sent) = match open_for_switch(&entry.path).await {
        Ok(opened) => opened,
        // Open in another process: stay in the current session.
        Err(e) if e.downcast_ref::<LockError>().is_some() => {
            app.append_transcript_text(&format!("{}: {e}", text::ERROR));
            return Ok(None);
        }
        Err(e) => {
            app.append_transcript_text(&format!(
                "{}: {}: {e}",
                text::ERROR,
                text::REPL_RESUME_FAILED,
            ));
            return Ok(None);
        }
    };
    if let Err(e) = history::check_server(&locked.journal, &ctx.config.settings.base_url) {
        app.append_transcript_text(&format!("{}: {e}", text::ERROR));
        return Ok(None);
    }
    let mcp = session::Mcp::Reuse(std::sync::Arc::clone(&session.mcp));
    let session = session::start(ctx, setup, Source::Resume(Box::new(locked)), mcp).await?;
    Ok(Some(Next {
        recap: session.terminal_recap(recap),
        session,
        sent,
    }))
}

async fn switch(session: &mut Session, next: Next, app: &mut App, terminal: &mut AdaptiveTerminal) {
    if let Some(notice) = session.background.stop_notice() {
        app.append_transcript_text(&notice);
    }
    session
        .leave(|event| {
            app.append_notice(event);
            app.follow_transcript_tail();
            let _ = terminal.redraw(app);
        })
        .await;
    *session = next.session;
    app.reset_transcript_search_scope();
    app.append_transcript_text(&next.recap);
    app.follow_transcript_tail();
    app.input.resume_history(next.sent);
}

async fn ask_trust(ctx: &mut Context) -> anyhow::Result<bool> {
    let Some(question) = super::trust::trust_text(&ctx.config) else {
        return Ok(true);
    };
    let mouse = ctx.config.settings.tui.mouse;
    let Some(yes) = naparnik_tui::terminal::ask_trust(&question, mouse).await? else {
        return Ok(false);
    };
    super::trust::answer(ctx, yes)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::{describe_with_hint, every_kind};
    use naparnik_api::ErrorKind;
    use naparnik_core::config::PermissionMode;
    use naparnik_core::protocol::{Event, Op};
    use naparnik_core::session::{JournalRecord, SessionMeta};
    use naparnik_tui::AppInput;

    #[tokio::test]
    async fn an_interrupt_keeps_logout_results_and_names_the_remaining_server() {
        let (tx, replies) = unbounded_channel();
        let (requests, _rx) = unbounded_channel();
        let mut host = tokio::spawn(async {});
        tx.send(HostReply::SignOutEnded {
            server: "one".into(),
            end: Err("Busy".into()),
        })
        .unwrap();
        let (lines, interrupted) = wait_logouts(
            vec!["one".into(), "two".into()],
            requests,
            replies,
            &mut host,
            Duration::from_secs(10),
            std::future::ready(()),
        )
        .await;
        assert!(interrupted);
        assert!(lines[0].contains("Busy"));
        assert!(lines[1].contains("naparnik mcp logout two"));
        assert_eq!(lines.len(), 2);
    }

    #[tokio::test]
    async fn resume_from_the_screen_keeps_a_saved_plan() -> anyhow::Result<()> {
        use naparnik_core::session::{JournalSink as _, JournalWriter, SessionState, journal_path};

        let tmp = tempfile::tempdir()?;
        let base = "https://example.invalid";
        let mut ctx = Context::fixture(&tmp.path().canonicalize()?, base, "fake-key")?;
        ctx.config.settings.skip_all_confirmations = true;
        let meta = SessionMeta::new(ctx.cwd.clone(), ctx.cwd.clone(), base.into());
        JournalWriter::create(&ctx.dirs.data, &meta)?.state(&SessionState {
            conversation_uuid: None,
            leaf_uuid: None,
            pending_calls: Vec::new(),
            unconfirmed_calls: Vec::new(),
            preamble_due: false,
            mode: PermissionMode::Plan,
            title: None,
            extra_dirs: Vec::new(),
        })?;
        let entry = ResumeEntry {
            path: journal_path(&ctx.dirs.data, &meta.session_id).unwrap(),
            session_id: meta.session_id,
            label: String::new(),
            search: String::new(),
        };
        let setup = Setup {
            mode: None,
            max_rounds: None,
            non_interactive: false,
            persist_rules: false,
            ignore_budget: false,
            prefetch_budget: false,
            yolo: false,
        };
        let new = Source::New { journal: false };
        let mut current = session::start(&ctx, setup, new, session::Mcp::Start).await?;
        assert_eq!(current.mode, PermissionMode::FullAuto);
        let retention = session::start_retention(&ctx, &current);
        let mut app = session_app(TuiOptions::from_env(current.mode, true));
        let mut next = open_next(&ctx, setup, &retention, &mut current, &entry, &mut app)
            .await?
            .unwrap();
        current.leave(|_| {}).await;
        next.session.close().await;
        retention.finish().await;
        assert_eq!(next.session.mode, PermissionMode::Plan);
        let hint = "режиме plan. Для выхода введите /mode ask.";
        assert!(next.recap.contains(hint), "{}", next.recap);
        Ok(())
    }

    #[test]
    fn a_switch_keeps_pending_notices_and_warnings_in_the_transcript() {
        let mut app = session_app(TuiOptions::from_env(PermissionMode::Ask, true));
        let mut live = session_app(TuiOptions::from_env(PermissionMode::Ask, true));
        app.handle(AppInput::Resize(1000, 40));
        live.handle(AppInput::Resize(1000, 40));
        for event in [
            Event::Notice {
                message: "git still running".into(),
            },
            Event::Warning {
                message: "partial patch".into(),
            },
        ] {
            app.append_notice(&event);
            live.handle(AppInput::Engine(event));
        }
        assert!(app.transcript().eq(live.transcript()));
        app.reset_transcript_search_scope();
        app.append_transcript_text("recap");
        let lines: Vec<_> = app.transcript().map(ToString::to_string).collect();
        assert!(
            lines
                .join("\n")
                .contains("git still running\nпредупреждение: partial patch\nrecap")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_blocked_journal_read_can_be_interrupted() {
        use naparnik_core::session::SessionLock;

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("slow.jsonl");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let (reading, interrupt) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let fifo = path.clone();
        let writer = std::thread::spawn(move || {
            let _writer = std::fs::OpenOptions::new().write(true).open(fifo).unwrap();
            // The reader is inside fs::read. Bound the wait even if it blocks the runtime.
            let _ = reading.send(());
            wait.recv_timeout(Duration::from_secs(5))
        });
        let interrupted = tokio::select! {
            biased;
            _ = open_for_switch(&path) => false,
            result = interrupt => result.is_ok(),
        };
        let held = SessionLock::acquire(&path);
        let _ = release.send(());
        assert!(interrupted);
        writer.join().unwrap().unwrap();
        assert!(matches!(held, Err(LockError::Held { .. })));
        tokio::time::timeout(Duration::from_secs(5), async {
            while SessionLock::acquire(&path).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn a_busy_session_keeps_its_lock_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("busy.jsonl");
        let _held = naparnik_core::session::SessionLock::acquire(&path).unwrap();
        let error = open_for_switch(&path).await.unwrap_err();
        assert!(matches!(error.downcast_ref(), Some(LockError::Held { .. })));
    }

    #[tokio::test]
    async fn staying_in_the_session_keeps_its_loops_and_goal() -> anyhow::Result<()> {
        use naparnik_core::queue::{MessageQueue, Queued};

        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let ctx = Context::fixture(&root, "https://example.invalid", "fake")?;
        let setup = Setup {
            mode: Some(PermissionMode::Ask),
            max_rounds: None,
            non_interactive: false,
            persist_rules: false,
            ignore_budget: false,
            prefetch_budget: false,
            yolo: false,
        };
        let source = Source::New { journal: false };
        let mut current = session::start(&ctx, setup, source, session::Mcp::Start).await?;
        let mut app = session_app(TuiOptions::from_env(current.mode, true));
        let queue = MessageQueue::default();
        queue.push(Queued::Command("/loop 1m check".into()));
        queue.push(Queued::Command("/goal ready".into()));
        app.set_queue(queue);
        app.handle(AppInput::Tick(std::time::Instant::now()));
        app.handle(AppInput::Engine(Event::TurnStarted));
        app.handle(AppInput::Engine(Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 0,
            stopped_by_user: false,
        }));
        let before = app.loop_status().unwrap();
        assert!(
            before.contains("цикл") && before.contains("цель"),
            "{before}"
        );
        app.status.mode = PermissionMode::AutoEdit;
        finish_resume(&ctx, &mut app, &current, false);
        assert_eq!(app.loop_status(), Some(before));
        assert_eq!(app.status.mode, PermissionMode::AutoEdit);
        finish_resume(&ctx, &mut app, &current, true);
        assert_eq!(app.loop_status(), None);
        assert_eq!(app.status.mode, current.mode);
        current.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn files_of_an_added_directory_are_offered_by_their_absolute_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        for file in ["proj/a.rs", "proj/keys/c.rs", "lib/src/b.rs", "lib/.env"] {
            let file = base.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "x").unwrap();
        }
        let root = base.join("proj");
        let rules = naparnik_core::config::PermissionRules::default();
        let protected = vec![root.join("keys")];
        let mut policy =
            PermissionPolicy::new(PermissionMode::Ask, &rules, &root, protected).unwrap();
        let (changes, watched) = watch::channel(policy.clone());
        let (tx, mut rx) = unbounded_channel();
        let task = send_files(root, watched, tx);
        let first = rx.recv().await;
        assert!(matches!(first, Some(HostReply::Files(i)) if i.paths == ["a.rs"]));
        let lib = policy.add_root(&base.join("lib"), None, &[]).unwrap();
        changes.send_replace(policy);
        let expected = format!("{}/src/b.rs", shown_root(&lib));
        let second = rx.recv().await;
        assert!(
            matches!(&second, Some(HostReply::Files(i)) if i.paths == ["a.rs", expected.as_str()]),
            "{second:?}"
        );
        task.abort();
    }

    #[test]
    fn unsaved_refusal_is_visible_on_the_session_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let mut ctx = Context::fixture(tmp.path(), "https://example.invalid", "fake").unwrap();
        std::fs::create_dir_all(ctx.dirs.config.parent().unwrap()).unwrap();
        std::fs::write(&ctx.dirs.config, "not a directory").unwrap();
        let before = ctx.config.warnings.len();
        crate::commands::trust::answer(&mut ctx, false).unwrap();
        let mut app = session_app(TuiOptions::from_env(PermissionMode::Ask, false));
        app.handle(AppInput::Resize(1000, 40));
        startup_notices(&ctx, &mut app, before);
        app.prepare_transcript();
        let warning = &ctx.config.warnings[before];
        assert!(
            app.transcript()
                .any(|line| line.to_string().contains(warning))
        );
    }

    #[tokio::test]
    async fn transcript_replay_does_not_mask_a_terminal_error_or_interrupt() {
        let interrupts = Interrupts::new().unwrap();
        let calls = std::cell::Cell::new(0);
        let fail = || {
            calls.set(calls.get() + 1);
            Err(std::io::Error::other("replay error"))
        };
        let error = Err(anyhow::anyhow!("terminal error"));
        let failure = finish_with_replay(&interrupts, error, fail);
        assert_eq!(failure.unwrap_err().to_string(), "terminal error");
        assert_eq!(
            finish_with_replay(&interrupts, Ok(EXIT_INTERRUPTED), fail).unwrap(),
            EXIT_INTERRUPTED
        );
        assert_eq!(
            finish_with_replay(&interrupts, Ok(EXIT_OK), fail)
                .unwrap_err()
                .to_string(),
            "replay error"
        );
        assert_eq!(calls.get(), 3);
    }

    /// What the screen shows for an engine error of `kind` with the text "detail".
    fn shown_error(kind: ErrorKind) -> String {
        let mut app = session_app(TuiOptions::from_env(PermissionMode::Ask, true));
        show_error_in(&mut app, kind)
    }

    fn show_error_in(app: &mut App, kind: ErrorKind) -> String {
        app.handle(AppInput::Resize(1000, 40));
        let message = "detail".to_owned();
        app.handle(AppInput::Engine(Event::Error {
            kind,
            message,
            rate_limit: None,
        }));
        let lines: Vec<String> = app.transcript().map(ToString::to_string).collect();
        lines.join("\n")
    }

    #[test]
    fn the_session_screen_uses_the_wait_on_a_live_event() {
        let mut app = session_app(TuiOptions::from_env(PermissionMode::Ask, true));
        app.handle(AppInput::Resize(1000, 40));
        app.handle(AppInput::Engine(Event::Error {
            kind: ErrorKind::RateLimited,
            message: "slow".to_owned(),
            rate_limit: Some(naparnik_api::RateLimit {
                wait: Some(std::time::Duration::from_secs(300)),
                filename: None,
            }),
        }));
        let lines: Vec<String> = app.transcript().map(ToString::to_string).collect();
        assert!(lines.join("\n").contains("подождите 5 минут и повторите"));
    }

    #[test]
    fn the_session_screen_uses_the_proxy_exception_on_network_errors() {
        if !crate::proxy::testing::in_proxy_child() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::fixture(dir.path(), "http://127.0.0.1:9", "fake-key").unwrap();
        let mut app = configured_app(&ctx, TuiOptions::from_env(PermissionMode::Ask, true));
        let screen = show_error_in(&mut app, ErrorKind::Network);
        assert!(screen.contains("напрямую, без прокси"), "{screen}");
    }

    #[test]
    fn a_network_event_names_the_session_proxy_or_a_direct_connection() {
        let env = std::collections::HashMap::<String, String>::from([
            ("HTTPS_PROXY".into(), "http://proxy.example.com:3128".into()),
            ("HTTP_PROXY".into(), "http://other.example.com:3128".into()),
            ("NO_PROXY".into(), "127.0.0.1".into()),
        ]);
        for (server, expected) in [
            (
                "https://api.example.com",
                "HTTPS_PROXY=http://proxy.example.com:3128",
            ),
            ("http://127.0.0.1:8000", "напрямую, без прокси"),
        ] {
            let hint = crate::proxy::advice(&env, Some(server));
            let mut app = session_app(TuiOptions::from_env(PermissionMode::Ask, true));
            app.set_network_hint(hint.clone());
            let screen = show_error_in(&mut app, ErrorKind::Network);
            assert!(screen.contains(expected), "{screen}");

            let mut stderr = Vec::new();
            let mut renderer =
                crate::render::Renderer::new(Vec::new(), &mut stderr).with_network_hint(hint);
            renderer
                .event(&Event::Error {
                    rate_limit: None,
                    kind: ErrorKind::Network,
                    message: "detail".to_owned(),
                })
                .unwrap();
            let err = String::from_utf8(stderr).unwrap();
            assert!(err.contains(expected), "{err}");
        }
    }

    /// Every advice `describe_with_hint` gives is on the TUI's screen, for every kind of error.
    #[test]
    fn the_screen_says_what_to_do_about_every_kind_of_error() {
        for kind in every_kind() {
            let shown = shown_error(kind);
            let expected = describe_with_hint(kind, "detail", None, None);
            assert!(shown.contains(&expected), "{kind:?}: {shown}");
        }
        let unauthorized = shown_error(ErrorKind::Unauthorized);
        assert!(unauthorized.contains("naparnik login"), "{unauthorized}");
        let tariff = shown_error(ErrorKind::NoActiveTariff);
        assert!(tariff.contains("code.1c.ai/tokens"), "{tariff}");
        let network = shown_error(ErrorKind::Network);
        assert!(network.contains(text::NETWORK_HINT), "{network}");
    }

    /// Up in a resumed session brings back what was sent in it.
    #[test]
    fn a_resumed_session_brings_its_sent_messages_into_the_input_history() {
        let event = |event| JournalRecord::Event {
            ts: String::new(),
            event,
        };
        let journal = Journal {
            path: PathBuf::from("/x.jsonl"),
            meta: SessionMeta::new(PathBuf::from("/p"), PathBuf::from("/p"), "u".into()),
            records: vec![
                JournalRecord::Op {
                    ts: String::new(),
                    op: Op::UserInput {
                        text: "первый".into(),
                    },
                },
                event(Event::user("первый".into())),
                event(Event::AssistantMessage {
                    uuid: "a".into(),
                    text: "ответ".into(),
                    tool_calls: Vec::new(),
                    perhaps_cut: false,
                }),
                event(Event::user("второй\nстрокой".into())),
            ],
            last_state: None,
            warnings: Vec::new(),
        };
        let sent = sent_messages(&journal);
        assert_eq!(sent, ["первый", "второй\nстрокой"]);
        let mut app: App = TuiOptions::from_env(PermissionMode::Ask, true).app();
        app.input.set_history(sent);
        assert_eq!(app.input.history(), ["первый", "второй\nстрокой"]);
    }
}
