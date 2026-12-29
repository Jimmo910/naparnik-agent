//! Loading a saved session at startup and switching sessions in the line dialogue.

use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use naparnik_core::display::sanitize;
use naparnik_core::session::{LockError, list_sessions};

use super::{Read, Repl, loops, typed::Output};
use crate::cli::{Cli, SessionArgs};
use crate::context::Context;
use crate::history;
use crate::session::{self, Source};
use crate::signals::Interrupts;
use crate::text;

/// Which session the dialogue starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// A new session.
    New,
    /// The latest session of the project (`--continue`, `resume` without an id).
    Continue,
    /// The session with this id (`resume <id>`): in its own working directory unless `--cwd`.
    Resume(String),
}

/// No session changes until the new one is ready. The worker owns its lock until it returns.
pub(super) async fn until_interrupt<T>(
    interrupts: &mut Interrupts,
    operation: impl Future<Output = T>,
    mut err: impl Write,
) -> io::Result<Option<T>> {
    tokio::select! {
        biased;
        () = interrupts.next() => {
            writeln!(err, "\n{}", text::INTERRUPTED)?;
            Ok(None)
        }
        result = operation => Ok(Some(result)),
    }
}

pub(in crate::commands) struct Loaded {
    pub ctx: Context,
    pub journal: Option<history::Locked>,
    pub args: SessionArgs,
    pub needs_login: bool,
}

/// Keep disk work on one worker, including the saved working directory and the key.
pub(in crate::commands) async fn load(
    interrupts: &mut Interrupts,
    cli: Cli,
    args: SessionArgs,
    start: Start,
) -> anyhow::Result<Option<Loaded>> {
    lookup(interrupts, Output::plain(io::stderr()), move || {
        let (ctx, journal) = load_session(&cli, &args, start)?;
        Ok(Loaded {
            needs_login: crate::commands::onboarding::needs_login(&ctx),
            ctx,
            journal,
            args,
        })
    })
    .await
}

fn load_session(
    cli: &Cli,
    args: &SessionArgs,
    start: Start,
) -> anyhow::Result<(Context, Option<history::Locked>)> {
    let context = |cwd: Option<&Path>| Context::load_for(cli, cwd, args.trust_project);
    let (ctx, locked) = match start {
        Start::New => return Ok((context(args.cwd.as_deref())?, None)),
        Start::Continue => {
            let ctx = context(args.cwd.as_deref())?;
            let locked = history::latest(&ctx.dirs.data, &ctx.config.project_root)?;
            (ctx, locked)
        }
        Start::Resume(id) => {
            let locked = history::by_id(&history::data_dir()?, &id)?;
            let cwd = history::resume_cwd(args.cwd.as_deref(), &locked.journal);
            (context(cwd.as_deref())?, locked)
        }
    };
    history::check_server(&locked.journal, &ctx.config.settings.base_url)?;
    Ok((ctx, Some(locked)))
}

async fn lookup<T: Send + 'static>(
    interrupts: &mut Interrupts,
    err: impl Write,
    read: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<Option<T>> {
    let reading = async { tokio::task::spawn_blocking(read).await? };
    until_interrupt(interrupts, reading, err).await?.transpose()
}

pub(super) async fn open_for_switch(
    interrupts: &mut Interrupts,
    path: &Path,
    mut err: impl Write,
) -> io::Result<Option<history::Locked>> {
    let path = path.to_owned();
    match lookup(interrupts, &mut err, move || history::open(&path)).await {
        Ok(locked) => return Ok(locked),
        Err(e) if e.is::<LockError>() => writeln!(err, "{}: {e}", text::ERROR)?,
        Err(e) => writeln!(err, "{}: {}: {e}", text::ERROR, text::REPL_RESUME_FAILED)?,
    }
    Ok(None)
}

impl Repl {
    /// `/resume [number]`: lists the other sessions of the project, asks for a number unless one
    /// was given, and switches to the chosen one.
    pub(super) async fn resume(&mut self, number: &str) -> anyhow::Result<()> {
        let data = self.ctx.dirs.data.clone();
        let listing = tokio::task::spawn_blocking(move || list_sessions(&data));
        let err = self.term.lines.output(io::stderr());
        let Some(sessions) = until_interrupt(&mut self.term.interrupts, listing, err).await? else {
            return Ok(());
        };
        let sessions = history::resumable(
            sessions?,
            &self.ctx.config.project_root,
            &self.session.session_id,
        );
        if sessions.is_empty() {
            self.term.lines.say(text::REPL_RESUME_NONE)?;
            return Ok(());
        }
        let answer = if number.is_empty() {
            self.term.lines.say(text::REPL_RESUME_TITLE)?;
            self.term
                .lines
                .output(io::stdout())
                .write_all(history::numbered(&sessions).as_bytes())?;
            match self.term.ask(text::REPL_RESUME_PROMPT).await? {
                Read::Line(line) => line,
                Read::Eof => {
                    self.eof = true;
                    return Ok(());
                }
                Read::Interrupted | Read::Due => {
                    self.term.lines.say("")?;
                    return Ok(());
                }
            }
        } else {
            number.to_owned()
        };
        if answer.trim().is_empty() {
            return Ok(());
        }
        let Some(chosen) = history::pick(&answer, sessions.len()).and_then(|i| sessions.get(i))
        else {
            self.term.lines.say(&format!(
                "{} {}",
                text::REPL_RESUME_BAD_NUMBER,
                sanitize(answer.trim())
            ))?;
            return Ok(());
        };
        if !self.retention.protect(&chosen.session_id) {
            self.term.lines.say(text::REPL_RESUME_REMOVED)?;
            return Ok(());
        }
        let err = self.term.lines.output(io::stderr());
        let Some(locked) = open_for_switch(&mut self.term.interrupts, &chosen.path, err).await?
        else {
            return Ok(());
        };
        if let Err(e) = history::check_server(&locked.journal, &self.ctx.config.settings.base_url) {
            self.term.lines.error(e)?;
            return Ok(());
        }
        self.switch(locked).await
    }

    /// Runs the session of `locked` in place of the current one.
    pub(super) async fn switch(&mut self, locked: history::Locked) -> anyhow::Result<()> {
        let recap = history::recap_text(&locked.journal);
        let mcp = session::Mcp::Reuse(Arc::clone(&self.session.mcp));
        let starting = session::start(&self.ctx, self.setup, Source::Resume(Box::new(locked)), mcp);
        let err = self.term.lines.output(io::stderr());
        let Some(session) = until_interrupt(&mut self.term.interrupts, starting, err).await? else {
            return Ok(());
        };
        let session = session?;
        if let Some(notice) = self.session.background.stop_notice() {
            self.term.lines.say(&notice)?;
        }
        self.session
            .leave(|event| {
                let _ = self.renderer.event(event);
            })
            .await;
        let old = std::mem::replace(&mut self.session, session);
        // The old session is closed: another process may open it now.
        drop(old.lock);
        self.mode = self.session.mode;
        self.loops = loops::scheduler(&self.ctx, &self.session);
        self.watch.switch(&self.session, &self.ctx);
        self.conversation = None;
        self.status = None;
        self.term
            .lines
            .output(io::stderr())
            .write_all(self.session.terminal_recap(recap).as_bytes())?;
        // Typed behind the command, for the session that is closed.
        self.term.lines.print_not_sent(&old.handle.queue)?;
        self.startup().await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use naparnik_core::session::SessionLock;
    use std::time::Duration;

    #[tokio::test]
    async fn startup_interrupts_a_blocked_lookup_and_keeps_the_listener() {
        let mut interrupts = Interrupts::new().unwrap();
        let keys = interrupts.keyboard();
        let found = lookup(&mut interrupts, io::sink(), || Ok(42))
            .await
            .unwrap();
        assert_eq!(found, Some(42));
        let (release, wait) = std::sync::mpsc::channel();
        let mut notices = Vec::new();
        let blocked = lookup(&mut interrupts, &mut notices, move || {
            keys.send(())?;
            wait.recv_timeout(Duration::from_secs(5))?;
            Ok(42)
        });
        let result = tokio::time::timeout(Duration::from_secs(2), blocked).await;
        release.send(()).unwrap();
        assert_eq!(result.unwrap().unwrap(), None);
        assert_eq!(notices, format!("\n{}\n", text::INTERRUPTED).as_bytes());
        assert_eq!(interrupts.presses(), 1);
    }

    #[tokio::test]
    async fn interrupt_stops_waiting_for_a_locked_journal() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("slow.jsonl");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        let mut interrupts = Interrupts::new().unwrap();
        let keys = interrupts.keyboard();
        let (release, wait) = std::sync::mpsc::channel();
        let fifo = path.clone();
        let writer = std::thread::spawn(move || {
            let _writer = std::fs::OpenOptions::new().write(true).open(fifo).unwrap();
            keys.send(()).unwrap();
            wait.recv_timeout(Duration::from_secs(5))
        });
        let opened = open_for_switch(&mut interrupts, &path, io::sink())
            .await
            .unwrap();
        let held = SessionLock::acquire(&path);
        let _ = release.send(());
        writer.join().unwrap().unwrap();
        assert!(opened.is_none());
        assert!(matches!(held, Err(LockError::Held { .. })));
        tokio::time::timeout(Duration::from_secs(5), async {
            while SessionLock::acquire(&path).is_err() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
}
