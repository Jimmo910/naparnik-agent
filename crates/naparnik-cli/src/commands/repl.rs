//! The line-by-line dialogue (`naparnik` without a subcommand with `--no-tui`, stdin or stdout
//! not a terminal, or `TERM=dumb`; otherwise the TUI of `tui.rs` runs).
//!
//! Thin on purpose: the engine does the work; this reads lines, turns commands into ops, asks
//! approvals and prints events through the shared renderer. Ctrl+C interrupts the turn, Ctrl+D
//! (end of input) quits.
//!
//! Ctrl+C at the prompt (no turn running) prints a hint; a second one within [`DOUBLE_PRESS`]
//! quits the dialogue with exit code 0, like Ctrl+D and `/quit`: it is the normal way out, not
//! an error, and the session is saved and can be resumed. Ctrl+C in a `\` continuation only drops
//! the lines typed so far.
//!
//! `/resume` switches to another session of the project in the same process: the new engine is
//! started on the chosen journal, the old one is shut down, the recap is printed. The permission
//! mode of the switched-to session is its saved one unless `--mode` was given or the saved one
//! is wider than the configured mode (then the configured one, with a warning). The working
//! directory stays the current one. A session the retention job has already started removing
//! cannot be switched to; a switched-to session is protected from the job.
//!
//! Lines typed during a turn: see `typed`.
//!
//! `/diff` runs the fixed read-only `git diff --stat` (no engine, no shell; sandboxed when the
//! sandbox is active), hardened as described in [`super::diff`]; no permission table for it.

use std::io::{self, IsTerminal as _, Write as _};
use std::time::{Duration, Instant};

use anyhow::bail;
use naparnik_core::config::PermissionMode;
use naparnik_core::display::sanitize;
use naparnik_core::permissions::mode_label;
use naparnik_core::protocol::{Decision, Event, Op};
use naparnik_core::session::{LockError, list_sessions};
use naparnik_core::slash::{Command, DiffShow, Input, parse_input_with};
use naparnik_tui::notify::LineSignals;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::cli::{Cli, SessionArgs};
use crate::commands::budget;
use crate::context::Context;
use crate::errors::{EXIT_INTERRUPTED, EXIT_OK, describe_api_error};
use crate::history;
use crate::render::Renderer;
use crate::retention::Retention;
use crate::session::{self, Session, Setup, Source};
use crate::signals::Interrupts;
use crate::text;

use super::trust::trust_text;
pub use answers::{continue_line, limit_decision, parse_yes_no};
use typed::{Lines, Typed};

mod answers;
mod background;
mod changes;
mod context;
mod loops;
mod mcp;
mod memory;
pub(super) mod question;
mod rewind;
mod session_commands;
mod shell;
mod signals;
mod status;
mod switch;
mod typed;
mod workmate;

/// The dialogue's clock (Ctrl+C presses, loop runs): its only clock read.
fn now() -> Instant {
    Instant::now()
}

/// Two Ctrl+C at the prompt within this time quit the dialogue.
pub const DOUBLE_PRESS: Duration = Duration::from_secs(2);

/// What a Ctrl+C at the prompt does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// The first one: print the hint.
    Hint,
    /// The second one within [`DOUBLE_PRESS`]: quit.
    Quit,
}

/// Ctrl+C presses at the prompt; the clock is injectable for tests.
pub struct IdlePresses {
    clock: Box<dyn Fn() -> Instant + Send>,
    last: Option<Instant>,
}

impl Default for IdlePresses {
    fn default() -> Self {
        Self::new()
    }
}

impl IdlePresses {
    pub fn new() -> Self {
        Self::with_clock(now)
    }

    pub fn with_clock(clock: impl Fn() -> Instant + Send + 'static) -> Self {
        Self {
            clock: Box::new(clock),
            last: None,
        }
    }

    /// A press now.
    pub fn press(&mut self) -> Press {
        let now = (self.clock)();
        match self.last.take() {
            Some(previous) if now.saturating_duration_since(previous) <= DOUBLE_PRESS => {
                Press::Quit
            }
            _ => {
                self.last = Some(now);
                Press::Hint
            }
        }
    }

    /// Something else happened (a line was entered): the next press is a first one again.
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// An answer to `Разрешить? [y] да  [a] всегда  [n] нет`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    Always,
    No,
}

/// `y`/`yes`/`да`, `a`/`always`/`всегда`, `n`/`no`/`нет` in any case; anything else: `None`
/// (asked again). The keys count, not the letters: with the Russian layout on, the keys y / a / n
/// type `н` / `ф` / `т`, so these single letters are `y` / `a` / `n` (the same as in the TUI
/// dialog; `н` is "yes", the key of `y`, never "нет").
pub fn parse_approval(answer: &str) -> Option<Answer> {
    match answers::by_key(answer.trim().to_lowercase()).as_str() {
        "y" | "yes" | "да" => Some(Answer::Yes),
        "a" | "always" | "всегда" => Some(Answer::Always),
        "n" | "no" | "нет" => Some(Answer::No),
        _ => None,
    }
}

/// What reading a line gave.
enum Read {
    Line(String),
    Eof,
    Interrupted,
    /// A loop run is due ([`Typed::Due`]).
    Due,
}

/// Lines of stdin and Ctrl+C presses.
struct Terminal {
    lines: Lines,
    interrupts: Interrupts,
    presses: IdlePresses,
    /// The lines of an unfinished `\` continuation typed during a turn.
    typed: String,
    /// The last line was not an answer: the terminal may still hold the end of the same paste.
    paste_open: bool,
}

/// Only EOF closes the channel without an error. Never send a partial line on failure.
fn read_lines(input: impl io::BufRead, tx: &UnboundedSender<io::Result<String>>) {
    for bytes in input.split(b'\n') {
        let line = bytes.map(|buf| {
            String::from_utf8_lossy(&buf)
                .trim_end_matches('\r')
                .to_owned()
        });
        let failed = line.is_err();
        if tx.send(line).is_err() || failed {
            break;
        }
    }
}

impl Terminal {
    fn new() -> anyhow::Result<Self> {
        let (tx, lines) = unbounded_channel();
        // Before the thread reads: on Windows a question about a pipe waits for a read of it.
        let drop_typeahead = std::io::stdin().is_terminal();
        std::thread::spawn(move || read_lines(io::stdin().lock(), &tx));
        Ok(Self {
            lines: Lines {
                rx: lines,
                drop_typeahead,
            },
            interrupts: Interrupts::new()?,
            presses: IdlePresses::new(),
            typed: String::new(),
            paste_open: false,
        })
    }

    async fn read_line(&mut self, prompt: &str) -> io::Result<Read> {
        self.read_until(prompt, None).await
    }

    /// [`Self::read_line`] that gives up with [`Read::Due`] at `due`; a line or Ctrl+C that
    /// came first wins.
    async fn read_until(&mut self, prompt: &str, due: Option<Instant>) -> io::Result<Read> {
        {
            let mut stdout = io::stdout().lock();
            stdout.write_all(prompt.as_bytes())?;
            stdout.flush()?;
        }
        Ok(tokio::select! {
            biased;
            line = self.lines.recv() => line.transpose()?.map_or(Read::Eof, Read::Line),
            () = self.interrupts.next() => Read::Interrupted,
            () = loops::sleep_until(due) => Read::Due,
        })
    }

    /// One input with `\` continuations; [`Typed::Due`] at `due` if nothing was typed by then.
    async fn read_input(&mut self, due: Option<Instant>) -> io::Result<Typed> {
        let mut acc = std::mem::take(&mut self.typed);
        let mut prompt = answers::prompt_after(&acc);
        loop {
            match self
                .read_until(prompt, due.filter(|_| acc.is_empty()))
                .await?
            {
                Read::Eof => return Ok(Typed::Eof),
                Read::Due => return Ok(Typed::Due),
                Read::Interrupted => {
                    println!();
                    if !acc.is_empty() {
                        acc.clear();
                        prompt = text::REPL_PROMPT;
                        self.presses.reset();
                        continue;
                    }
                    match self.presses.press() {
                        Press::Hint => eprintln!("{}", text::REPL_CTRL_C_HINT),
                        Press::Quit => return Ok(Typed::Quit),
                    }
                }
                Read::Line(line) => {
                    self.presses.reset();
                    self.paste_open = false;
                    if !continue_line(&mut acc, &line) {
                        return Ok(Typed::Input(acc));
                    }
                    prompt = text::REPL_CONTINUATION;
                }
            }
        }
    }
}

/// The answer to an approval request.
enum Answered {
    Decided(Decision),
    Interrupted,
    Eof,
}

/// `Event::Status` without its tag: context, 5 hours, week (percents).
type LastStatus = (Option<f64>, Option<f64>, Option<f64>);

struct Repl {
    trust: super::trust::TrustCommand,
    ctx: Context,
    setup: Setup,
    session: Session,
    retention: Retention,
    term: Terminal,
    renderer: Renderer<std::io::Stdout, std::io::Stderr>,
    mode: PermissionMode,
    /// The server conversation of the session, as the engine reported it.
    conversation: Option<String>,
    /// The last `Event::Status` of the session.
    status: Option<LastStatus>,
    /// The numbers of the last answer in the current context (`/context`).
    usage: Option<naparnik_core::context_report::LastUsage>,
    /// The input ended during a turn: quit after it.
    eof: bool,
    /// `git` for `/diff`, resolved at its first use.
    git: Option<std::path::PathBuf>,
    loops: naparnik_core::loops::Scheduler,
    signals: LineSignals,
    deliveries: naparnik_core::queue::Deliveries,
    _watch: background::Watch,
}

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

/// The context of the run and the journal to resume, if any.
pub(super) fn load(
    cli: &Cli,
    args: &SessionArgs,
    start: Start,
) -> anyhow::Result<(Context, Option<history::Locked>)> {
    let load = |cwd: Option<&std::path::Path>| Context::load_for(cli, cwd, args.trust_project);
    Ok(match start {
        Start::New => (load(args.cwd.as_deref())?, None),
        Start::Continue => {
            let ctx = load(args.cwd.as_deref())?;
            let locked = history::latest(&ctx.dirs.data, &ctx.config.project_root)?;
            history::check_server(&locked.journal, &ctx.config.settings.base_url)?;
            (ctx, Some(locked))
        }
        Start::Resume(id) => {
            let locked = history::by_id(&history::data_dir()?, &id)?;
            let cwd = history::resume_cwd(args.cwd.as_deref(), &locked.journal);
            let ctx = load(cwd.as_deref())?;
            history::check_server(&locked.journal, &ctx.config.settings.base_url)?;
            (ctx, Some(locked))
        }
    })
}

pub async fn run(cli: &Cli, args: &SessionArgs, start: Start) -> anyhow::Result<u8> {
    let (mut ctx, journal) = load(cli, args, start)?;
    if !super::onboarding::permit_session(&ctx).await? {
        return Ok(EXIT_OK);
    }
    let mut term = Terminal::new()?;
    if !ask_trust(&mut ctx, &mut term).await? {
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
    let source = match journal {
        Some(locked) => Source::Resume(Box::new(locked)),
        None => Source::New { journal: true },
    };
    // Ctrl+C while the MCP servers start: as in `exec`.
    let session = tokio::select! {
        session = session::start(&ctx, setup, source, session::Mcp::Start) => session?,
        () = term.interrupts.next() => {
            eprintln!("\n{}", text::INTERRUPTED);
            return Ok(EXIT_INTERRUPTED);
        }
    };
    let retention = session::start_retention(&ctx, &session);
    let (mode, confirmations) = (session.mode, session.confirmations);
    eprintln!(
        "{} {}, {} {}. {}",
        text::REPL_GREETING,
        crate::copy::place(&ctx),
        text::REPL_GREETING_MODE,
        mode_label(mode, confirmations),
        text::REPL_GREETING_HINT
    );
    if let Some(recap) = recap {
        eprint!("{}", session.terminal_recap(recap));
    }
    let mut repl = Repl {
        trust: super::trust::TrustCommand::new(&ctx),
        loops: loops::scheduler(&ctx, &session),
        signals: signals::start(&ctx),
        _watch: background::Watch::over(&session, &ctx),
        ctx,
        setup,
        session,
        retention,
        term,
        renderer: Renderer::new(std::io::stdout(), std::io::stderr())
            .with_dim(std::io::stderr().is_terminal())
            .with_confirmations(confirmations),
        mode,
        conversation: None,
        status: None,
        usage: None,
        eof: false,
        git: None,
        deliveries: naparnik_core::queue::Deliveries::default(),
    };
    let result = repl.run().await;
    repl.session.close().await;
    if result.is_ok() {
        repl.retention.finish().await;
    }
    repl._watch.finish().await;
    result.map(|()| EXIT_OK)
}

async fn ask_trust(ctx: &mut Context, term: &mut Terminal) -> anyhow::Result<bool> {
    let Some(question) = trust_text(&ctx.config) else {
        return Ok(true);
    };
    eprint!("{question}");
    loop {
        let Read::Line(line) = term.ask(text::TRUST_QUESTION).await? else {
            return Ok(false);
        };
        if matches!(line.trim(), "q" | "Q" | "3" | "/quit" | "/exit") {
            return Ok(false);
        }
        if let Some(yes) = parse_yes_no(&line) {
            super::trust::answer(ctx, yes)?;
            return Ok(true);
        }
        term.paste_open = true;
    }
}

impl Repl {
    fn send(&self, op: Op) -> anyhow::Result<()> {
        if self.session.handle.ops.send(op).is_err() {
            bail!(text::ENGINE_GONE);
        }
        Ok(())
    }

    /// The engine's start: `SessionStarted`, and after a resume whose conversation is gone, the
    /// `ResumeFailed` that follows it (shown; the next message starts a new conversation in the
    /// same session and journal).
    async fn startup(&mut self) -> anyhow::Result<()> {
        loop {
            let Some(event) = self.session.handle.events.recv().await else {
                bail!(text::ENGINE_GONE);
            };
            self.observe(&event);
            self.renderer.event(&event)?;
            if let Event::SessionStarted {
                conversation_uuid, ..
            } = &event
            {
                if conversation_uuid.is_some() || self.session.resumed_conversation.is_none() {
                    return Ok(());
                }
                let Some(event) = self.session.handle.events.recv().await else {
                    bail!(text::ENGINE_GONE);
                };
                self.observe(&event);
                self.renderer.event(&event)?;
                return Ok(());
            }
        }
    }

    async fn run(&mut self) -> anyhow::Result<()> {
        self.startup().await?;
        while !self.eof {
            self.signal_idle();
            let typed = match self.next_queued() {
                Some(typed) => typed,
                None => self.term.read_input(self.loops.next_due()).await?,
            };
            let input = match typed {
                Typed::Input(input) => input,
                Typed::Message(text) => {
                    self.send_message(text).await?;
                    self.show_notices()?;
                    continue;
                }
                Typed::Due => {
                    self.run_due().await?;
                    continue;
                }
                Typed::Eof | Typed::Quit => break,
            };
            match parse_input_with(&input, &self.session.workmate) {
                // Before the parser's trim: only a `!` typed first is a command.
                _ if input.starts_with('!') => self.shell(&input).await?,
                Input::Empty => {}
                Input::Text(text) => {
                    self.send_message(text).await?;
                }
                Input::Command(Command::Quit) => break,
                Input::Command(command) => self.command(command).await?,
            }
            self.show_notices()?;
        }
        Ok(())
    }

    async fn send_message(&mut self, text: String) -> anyhow::Result<()> {
        self.send(Op::UserInput { text })?;
        self.wait(|e| {
            matches!(
                e,
                Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
            )
        })
        .await
        .map(drop)
    }

    async fn command(&mut self, command: Command) -> anyhow::Result<()> {
        match command {
            Command::Help => println!("{}", text::repl_help(&self.session.workmate)),
            Command::New => self.new_conversation()?,
            Command::Trust(arg) => println!("{}", self.trust.run(&arg)),
            Command::Mode(None) => println!("{}", text::REPL_MODE_USAGE),
            Command::Mode(Some(mode)) => {
                self.send(Op::SetMode { mode })?;
                self.mode = mode;
                println!(
                    "{} {}",
                    text::REPL_MODE_SET,
                    mode_label(mode, self.session.confirmations)
                );
            }
            Command::Budget => match self.session.client.budget().await {
                Ok(b) => {
                    print!("{}", budget::render(&b));
                    self.send(Op::BudgetRead(b))?;
                    self.wait(|e| matches!(e, Event::Status { .. })).await?;
                }
                Err(e) => eprintln!("{}: {}", text::ERROR, describe_api_error(&e)),
            },
            Command::Compact(instruction) => {
                self.send(Op::Compact { instruction })?;
                self.wait(|e| {
                    matches!(
                        e,
                        Event::Compacted { .. } | Event::Warning { .. } | Event::Error { .. }
                    )
                })
                .await?;
            }
            Command::Tools => self.tools(),
            Command::Memory(words) => self.memory(&words),
            Command::AddDir(dir) => self.add_dir(dir).await?,
            Command::Mcp(command) => self.mcp(command).await,
            Command::Hooks => println!("{}", crate::hooks::status_text(&self.session.hooks)),
            Command::Resume(number) => self.resume(&number).await?,
            Command::Rewind => self.rewind().await?,
            Command::Sessions => {
                let data = self.ctx.dirs.data.clone();
                let sessions = tokio::task::spawn_blocking(move || list_sessions(&data)).await?;
                if sessions.is_empty() {
                    println!("{}", text::SESSIONS_NONE);
                } else {
                    print!("{}", history::table(&sessions));
                }
            }
            Command::Status(view) => self.status(view).await,
            Command::Agents(command) => self.agents(command).await?,
            Command::Diff(show) => self.diff(show).await,
            command @ (Command::Rename(_)
            | Command::Fork
            | Command::Export(_)
            | Command::Copy(_)) => self.session_command(command).await?,
            Command::Research(None) => println!("{}", naparnik_core::slash::RESEARCH_USAGE),
            Command::Research(Some(m)) | Command::Prompt(m) => self.send_message(m).await?,
            Command::Find(_) => println!("{}", naparnik_core::slash::FIND_UNAVAILABLE),
            Command::Mouse => println!("{}", naparnik_core::slash::MOUSE_UNAVAILABLE),
            Command::Theme(name) => super::look::print(&self.ctx, &name),
            Command::Config(arg) => super::config_list::print(&self.ctx.config, &arg),
            Command::Finish => println!("{}", naparnik_core::slash::FINISH_UNAVAILABLE),
            Command::Context(view) => self.context(view).await,
            Command::Ps(command) => println!("{}", self.session.background.command(command)),
            Command::Loop(command) => self.loop_command(command).await?,
            Command::Goal(command) => self.goal_command(command).await?,
            Command::Btw(question) => self.btw(question).await?,
            Command::Workmate(call) => self.workmate(&call).await?,
            Command::Unknown(name) => println!("{} {name}", text::REPL_UNKNOWN_COMMAND),
            Command::Quit => {}
        }
        Ok(())
    }

    /// `/resume [number]`: lists the other sessions of the project, asks for a number unless one
    /// was given, and switches to the chosen one.
    async fn resume(&mut self, number: &str) -> anyhow::Result<()> {
        let data = self.ctx.dirs.data.clone();
        let sessions = tokio::task::spawn_blocking(move || list_sessions(&data)).await?;
        let sessions = history::resumable(
            sessions,
            &self.ctx.config.project_root,
            &self.session.session_id,
        );
        if sessions.is_empty() {
            println!("{}", text::REPL_RESUME_NONE);
            return Ok(());
        }
        let answer = if number.is_empty() {
            println!("{}", text::REPL_RESUME_TITLE);
            print!("{}", history::numbered(&sessions));
            match self.term.ask(text::REPL_RESUME_PROMPT).await? {
                Read::Line(line) => line,
                Read::Eof => {
                    self.eof = true;
                    return Ok(());
                }
                Read::Interrupted | Read::Due => {
                    println!();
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
            println!(
                "{} {}",
                text::REPL_RESUME_BAD_NUMBER,
                sanitize(answer.trim())
            );
            return Ok(());
        };
        if !self.retention.protect(&chosen.session_id) {
            println!("{}", text::REPL_RESUME_REMOVED);
            return Ok(());
        }
        let locked = match history::open(&chosen.path) {
            Ok(locked) => locked,
            // Open in another process: stay in the current session.
            Err(e) if e.downcast_ref::<LockError>().is_some() => {
                eprintln!("{}: {e}", text::ERROR);
                return Ok(());
            }
            Err(e) => {
                eprintln!("{}: {}: {e}", text::ERROR, text::REPL_RESUME_FAILED);
                return Ok(());
            }
        };
        if let Err(e) = history::check_server(&locked.journal, &self.ctx.config.settings.base_url) {
            eprintln!("{}: {e}", text::ERROR);
            return Ok(());
        }
        self.switch(locked).await
    }

    /// `/diff`: see [`changes`].
    async fn diff(&mut self, show: Option<DiffShow>) {
        let Some(show) = show else {
            return println!("{}", naparnik_core::slash::DIFF_USAGE);
        };
        let path = std::env::var_os("PATH");
        self.changes(path.as_deref(), show).await;
    }

    /// Prints events until `done` matches one (returned); answers approval requests on the way.
    async fn wait(&mut self, done: impl Fn(&Event) -> bool) -> anyhow::Result<Event> {
        loop {
            tokio::select! {
                event = self.session.handle.events.recv() => {
                    let Some(event) = event else {
                        bail!(text::ENGINE_GONE);
                    };
                    if let Some(op) = self.answer_request(&event).await? {
                        self.send(op)?;
                        continue;
                    }
                    self.observe(&event);
                    self.renderer.event(&event)?;
                    self.queue_event(&event)?;
                    if let Event::Error { kind, message } = &event
                        && budget::wants_reset_time(*kind, message)
                        && let Some(note) = budget::reset_note(&self.session.client).await
                    {
                        eprintln!("{note}");
                    }
                    if done(&event) {
                        return Ok(event);
                    }
                }
                () = self.term.interrupts.next() => self.send(Op::Interrupt)?,
                Some(line) = self.term.lines.recv(), if self.term.lines.drop_typeahead => {
                    self.typed_in_turn(&line?)?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::question::{
        APPROVAL_PREVIEW_LINES, approval_prompt, approval_question, approval_text, call_danger,
        request_text, tool_answer,
    };
    use super::*;
    use naparnik_core::protocol::{ApprovalKind, Risk};

    #[test]
    fn the_reader_reports_a_failure_after_the_last_complete_line() {
        use std::io::{self, Read as _};

        struct Broken;
        impl io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::ConnectionReset.into())
            }
        }

        let input = io::BufReader::new(b"first\r\npartial".as_slice().chain(Broken));
        let (tx, mut rx) = unbounded_channel();
        read_lines(input, &tx);
        drop(tx);
        assert_eq!(rx.try_recv().unwrap().unwrap(), "first");
        let error = rx.try_recv().unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionReset);
        assert!(rx.is_closed() && rx.is_empty());
    }

    #[test]
    fn typeahead_does_not_discard_a_read_error() {
        let (tx, rx) = unbounded_channel();
        let mut lines = Lines {
            rx,
            drop_typeahead: true,
        };
        tx.send(Err(std::io::ErrorKind::ConnectionReset.into()))
            .unwrap();
        let error = lines.typeahead().unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
    }

    #[tokio::test]
    async fn research_stays_out_of_denial_comments_but_agent_phrases_are_allowed()
    -> anyhow::Result<()> {
        let comment = "Поручи агенту в src/main.rs проверить это";
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        for line in ["/research", "/research пример", comment] {
            tx.send(Ok(line.to_owned()))?;
        }
        drop(tx);
        let mut term = Terminal {
            lines: Lines {
                rx,
                drop_typeahead: false,
            },
            interrupts: crate::signals::Interrupts::new()?,
            presses: super::IdlePresses::new(),
            typed: String::new(),
            paste_open: false,
        };
        assert!(matches!(term.read_approval_comment().await?, Read::Line(line) if line == comment));
        Ok(())
    }

    /// The question of an agent names the agent in its reason: every kind shows the reason.
    #[test]
    fn every_kind_of_question_shows_its_reason() {
        for kind in [
            ApprovalKind::Tool,
            ApprovalKind::Unsandboxed,
            ApprovalKind::ServerTool,
            ApprovalKind::ContinueTurn,
            ApprovalKind::ServerToolLimit,
            ApprovalKind::RestoreDirs,
        ] {
            let shown = approval_question(kind, "x", Some("агент \"Ключи\""));
            assert!(shown.contains(": агент \"Ключи\""), "{kind:?}: {shown}");
        }
    }

    /// The limit question - continue gives `allow`, stop gives `deny` without a comment
    /// (the engine then stops the turn); "always" is not an answer there.
    #[test]
    fn limit_question_answers_give_the_exact_ops() {
        let op = |line: &str| {
            limit_decision(line).map(|decision| Op::Approval {
                request_id: 3,
                decision,
            })
        };
        assert_eq!(
            op("y"),
            Some(Op::Approval {
                request_id: 3,
                decision: Decision::Allow
            })
        );
        assert_eq!(
            op(" нет "),
            Some(Op::Approval {
                request_id: 3,
                decision: Decision::Deny { comment: None }
            })
        );
        assert_eq!(op("a"), None);
        assert_eq!(op("ф"), None);
        assert_eq!(
            op("т"),
            Some(Op::Approval {
                request_id: 3,
                decision: Decision::Deny { comment: None }
            })
        );
        let shown = approval_text(
            ApprovalKind::ServerToolLimit,
            "Поиск по ИТС: \"дата\"",
            Some("предел"),
            None,
        );
        assert_eq!(
            shown,
            "Предел серверных инструментов подряд, следующий вызов: Поиск по ИТС: \"дата\": предел"
        );
    }

    #[test]
    fn a_second_ctrl_c_within_two_seconds_quits() {
        use std::sync::{Arc, Mutex};
        let start = Instant::now();
        let now = Arc::new(Mutex::new(start));
        let clock = Arc::clone(&now);
        let mut presses = IdlePresses::with_clock(move || *clock.lock().unwrap());
        let at = |ms: u64| *now.lock().unwrap() = start + Duration::from_millis(ms);

        assert_eq!(presses.press(), Press::Hint);
        at(1_900);
        assert_eq!(presses.press(), Press::Quit);
        // After a quit the count starts again.
        at(2_000);
        assert_eq!(presses.press(), Press::Hint);
        // Too late: a first press again, which a quick one then follows.
        at(4_100);
        assert_eq!(presses.press(), Press::Hint);
        at(6_100);
        assert_eq!(presses.press(), Press::Quit);
        // A line entered in between: the next press is a first one.
        at(7_000);
        assert_eq!(presses.press(), Press::Hint);
        presses.reset();
        at(7_100);
        assert_eq!(presses.press(), Press::Hint);
    }

    #[test]
    fn backslash_continues_the_input() {
        let mut acc = String::new();
        assert!(continue_line(&mut acc, "первая \\"));
        assert!(continue_line(&mut acc, "вторая\\"));
        assert!(!continue_line(&mut acc, "третья"));
        assert_eq!(acc, "первая \nвторая\nтретья");
        let mut single = String::new();
        assert!(!continue_line(&mut single, "без продолжения"));
        assert_eq!(single, "без продолжения");
    }

    /// A run without the sandbox: the question names the command and carries the reason (which
    /// says it runs without isolation); no "always".
    #[test]
    fn an_unsandboxed_question_has_the_reason_and_no_always() {
        let line = approval_question(
            ApprovalKind::Unsandboxed,
            "npm ci",
            Some("команда будет выполнена БЕЗ изоляции (песочницы); причина: сеть"),
        );
        assert!(line.contains("npm ci"), "{line}");
        assert!(line.contains(text::APPROVAL_UNSANDBOXED), "{line}");
        assert!(line.ends_with("причина: сеть"), "{line}");
        assert!(!approval_prompt(ApprovalKind::Unsandboxed, true).contains("[a]"));
        assert!(approval_prompt(ApprovalKind::Tool, true).contains("[a]"));
    }

    #[test]
    fn approval_question_escapes_control_characters() {
        let line = approval_question(
            ApprovalKind::ServerTool,
            "search\r\x1b[2Kok",
            Some("причина\x1b[1A\x07"),
        );
        assert!(!line.contains(['\x1b', '\r', '\x07']), "{line:?}");
        assert!(
            line.contains("search\\x0d\\x1b[2Kok): причина\\x1b[1A\\x07"),
            "{line:?}"
        );
        let line = approval_question(ApprovalKind::Tool, "", Some("\u{9b}2J"));
        assert!(line.ends_with(": \\x9b2J"), "{line:?}");
    }

    #[test]
    fn the_line_dialog_keeps_a_git_patch_in_order_and_counts_all_cut_lines() {
        let patch = "diff --git a/a b/a\nold mode 100644\nnew mode 100755\n--- a/a\n+++ b/a\n\
            @@ -1 +1 @@\n-old\r\n+new\r\ndiff --git a/b b/b\n--- a/b\n+++ b/b\n\
            @@ -1 +1 @@\n-two\r\n+three\r\ndiff --git a/logo b/logo\nGIT binary patch\nliteral 1\nA";
        let long = format!("{patch}\n{}", "+data\r\n".repeat(40));
        let shown = approval_text(
            ApprovalKind::Tool,
            "files",
            None,
            Some(question::Preview::Other(&long)),
        );
        let expected = long
            .lines()
            .take(APPROVAL_PREVIEW_LINES)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            shown.starts_with(&format!("{expected}\n… ещё строк: 18\n")),
            "{shown}"
        );
        assert!(!shown.contains("\\x0d") && !shown.contains("невидимые"));
    }

    #[test]
    fn an_approval_prints_the_preview_before_the_question() {
        let diff = "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\x1b[2J\n+new";
        let shown = approval_text(
            ApprovalKind::Tool,
            "a.txt",
            None,
            Some(question::Preview::File(diff)),
        );
        assert_eq!(
            shown,
            format!(
                "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\\x1b[2J\n+new\n{}",
                approval_question(ApprovalKind::Tool, "a.txt", None)
            )
        );
        assert_eq!(
            approval_text(ApprovalKind::Tool, "a.txt", None, None),
            approval_question(ApprovalKind::Tool, "a.txt", None)
        );
        let long: String = (0..55).map(|i| format!("+{i}\n")).collect();
        let shown = approval_text(
            ApprovalKind::Tool,
            "a.txt",
            None,
            Some(question::Preview::Other(&long)),
        );
        let lines: Vec<&str> = shown.lines().collect();
        assert_eq!(lines.len(), APPROVAL_PREVIEW_LINES + 2);
        assert_eq!(lines[APPROVAL_PREVIEW_LINES - 1], "+39");
        assert_eq!(lines[APPROVAL_PREVIEW_LINES], "… ещё строк: 15");

        let diff = "@@ -1 +1 @@\n-a\n+b\n… [changed lines not fully shown: 3]";
        let shown = approval_text(
            ApprovalKind::Tool,
            "f",
            None,
            Some(question::Preview::File(diff)),
        );
        assert!(
            shown.contains("-a\n+b\nСтрок со скрытыми правками: 3"),
            "{shown}"
        );
        assert!(!shown.contains("changed lines not fully shown"));
    }

    #[tokio::test]
    async fn lines_typed_before_a_question_do_not_answer_it() {
        let (tx, rx) = unbounded_channel();
        let mut lines = Lines {
            rx,
            drop_typeahead: true,
        };
        // Typed during the turn, before the approval question appeared.
        tx.send(Ok("y".to_owned())).unwrap();
        tx.send(Ok("a".to_owned())).unwrap();
        assert_eq!(lines.typeahead().unwrap(), ["y", "a"]);
        // Typed after the question: this is the answer.
        tx.send(Ok("n".to_owned())).unwrap();
        assert_eq!(lines.recv().await.unwrap().unwrap(), "n");
        assert!(lines.typeahead().unwrap().is_empty());
        // The end of input survives the drop.
        tx.send(Ok("y".to_owned())).unwrap();
        drop(tx);
        assert_eq!(lines.typeahead().unwrap(), ["y"]);
        assert!(lines.recv().await.is_none());
    }

    #[tokio::test]
    async fn piped_lines_answer_questions_in_order() {
        let (tx, rx) = unbounded_channel();
        let mut lines = Lines {
            rx,
            drop_typeahead: false,
        };
        tx.send(Ok("y".to_owned())).unwrap();
        assert!(lines.typeahead().unwrap().is_empty());
        assert_eq!(lines.recv().await.unwrap().unwrap(), "y");
    }

    /// A dangerous command: the question names the danger (once, also when it is the reason, as
    /// in full-auto) and the prompt and the answers have no `a`.
    #[test]
    fn a_dangerous_command_shows_the_reason_and_offers_no_always() {
        let command = "cargo test; rm -rf x";
        let danger = call_danger(ApprovalKind::Tool, Some(Risk::Execute), command);
        assert_eq!(
            danger.map(|d| d.to_string()).as_deref(),
            Some("опасная команда: удаление файлов")
        );
        // ask / auto-edit: the mode asks, the danger is a line of its own.
        let shown = request_text(ApprovalKind::Tool, command, None, None, danger);
        assert_eq!(
            shown,
            format!(
                "{}\nОпасная команда: удаление файлов",
                approval_question(ApprovalKind::Tool, command, None)
            )
        );
        // full-auto: the reason is the danger, shown once.
        let reason = "опасная команда: удаление файлов";
        let shown = request_text(ApprovalKind::Tool, command, Some(reason), None, danger);
        assert_eq!(
            shown,
            approval_question(ApprovalKind::Tool, command, Some(reason))
        );
        assert_eq!(shown.matches("удаление файлов").count(), 1, "{shown}");
        // Another reason and the danger: both.
        let shown = request_text(
            ApprovalKind::Tool,
            command,
            Some("нужно подтверждение по правилу run_command(cargo *)"),
            None,
            danger,
        );
        assert!(
            shown.contains("по правилу") && shown.ends_with("Опасная команда: удаление файлов")
        );
        // No "always" in the prompt or the answers.
        let prompt = approval_prompt(ApprovalKind::Tool, false);
        assert_eq!(prompt, "Разрешить? [y] да  [n] нет: ");
        assert!(!prompt.contains("[a]"));
        assert_eq!(tool_answer("a", false), None);
        assert_eq!(tool_answer("всегда", false), None);
        assert_eq!(tool_answer("y", false), Some(Answer::Yes));
        assert_eq!(tool_answer("n", false), Some(Answer::No));
        // A safe command keeps them.
        assert_eq!(
            call_danger(ApprovalKind::Tool, Some(Risk::Execute), "cargo test"),
            None
        );
        assert_eq!(
            call_danger(ApprovalKind::ServerTool, None, "rm -rf x"),
            None
        );
        assert_eq!(
            approval_prompt(ApprovalKind::Tool, true),
            text::APPROVAL_PROMPT
        );
        assert_eq!(tool_answer("a", true), Some(Answer::Always));
    }

    #[test]
    fn approval_answers() {
        for (s, want) in [
            ("y", Some(Answer::Yes)),
            ("Y", Some(Answer::Yes)),
            (" да ", Some(Answer::Yes)),
            ("yes", Some(Answer::Yes)),
            ("a", Some(Answer::Always)),
            ("всегда", Some(Answer::Always)),
            ("n", Some(Answer::No)),
            ("НЕТ", Some(Answer::No)),
            // The keys y / a / n with the Russian layout on.
            ("н", Some(Answer::Yes)),
            (" Н ", Some(Answer::Yes)),
            ("ф", Some(Answer::Always)),
            ("Ф", Some(Answer::Always)),
            ("т", Some(Answer::No)),
            ("Т", Some(Answer::No)),
            ("", None),
            ("нт", None),
            ("д", None),
            ("maybe", None),
        ] {
            assert_eq!(parse_approval(s), want, "{s:?}");
        }
        assert_eq!(parse_yes_no("y"), Some(true));
        assert_eq!(parse_yes_no("н"), Some(true));
        assert_eq!(parse_yes_no("нет"), Some(false));
        assert_eq!(parse_yes_no("т"), Some(false));
        assert_eq!(parse_yes_no("a"), None);
        assert_eq!(parse_yes_no("ф"), None);
    }
}
