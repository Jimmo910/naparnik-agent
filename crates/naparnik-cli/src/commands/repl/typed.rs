//! Lines typed while a turn runs. At a terminal they wait in the session's queue
//! ([`naparnik_core::queue`]): the engine takes messages from it within the turn, the rest goes
//! after it, and nothing typed for the model answers a question. Piped input is a script: its
//! lines are read in order, by the questions too.

use std::io::{self, Write as _};
use std::time::{Duration, Instant};

use naparnik_core::config::PermissionMode;
use naparnik_core::display::sanitize;
use naparnik_core::permissions::mode_label;
use naparnik_core::protocol::{Decision, Event, Op};
use naparnik_core::queue::{MessageQueue, Queued, join};
use naparnik_core::slash::{AgentsCommand, Command, Input};
use naparnik_tui::terminal::line::{self, Submission};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::{Read, Repl, Terminal, continue_line, now};
use crate::status::StatusFacts;
use crate::text;

/// A line that comes sooner than this after a question was begun before it could be read (as
/// `ANSWER_DELAY` of the TUI).
const ANSWER_DELAY: Duration = Duration::from_millis(500);

fn suspend() -> io::Result<()> {
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, raise};

        line::Mode::restore();
        // An orphaned process group has no job-control parent to resume it.
        raise(Signal::SIGTSTP)?;
        line::Mode::resume()?;
        let _ = crate::field::stty(&["opost", "onlcr"]);
    }
    Ok(())
}

/// What the prompt or the queue gave.
pub(super) enum Typed {
    Input(String),
    /// A message from the queue: not parsed again.
    Message(String),
    /// The end of input.
    Eof,
    /// Ctrl+C twice.
    Quit,
    /// A loop run is due (only while nothing has been typed).
    Due,
}

/// The two terminal streams share the editor. Redirected writes pass through.
pub(super) struct Output<W>(W, Option<line::Prompt>);

impl<W> Output<W> {
    /// Startup and standalone commands run without an editor.
    pub(super) fn plain(writer: W) -> Self {
        Self(writer, None)
    }
}

impl<W: io::Write> io::Write for Output<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let Some(prompt) = &self.1 else {
            return self.0.write(buf);
        };
        prompt.write_output(&mut self.0, buf)
    }

    fn write_fmt(&mut self, args: std::fmt::Arguments<'_>) -> io::Result<()> {
        if self.1.is_none() {
            return self.0.write_fmt(args);
        }
        self.write_all(args.to_string().as_bytes())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

pub(super) type LineRenderer = crate::render::Renderer<Output<io::Stdout>, Output<io::Stderr>>;

/// Lines of stdin, read on a thread ahead of the questions that consume them.
pub(super) struct Lines {
    rx: UnboundedReceiver<io::Result<Submission>>,
    /// Only a live terminal reader needs a prompt for redisplaying the draft.
    prompt: Option<line::Prompt>,
    pasted: bool,
    pasted_draft: bool,
    failed: Option<io::Error>,
    /// Stdin is a terminal: lines typed before a question appeared do not answer it. Piped input
    /// is a script whose lines are meant in order, so it is kept.
    pub(super) drop_typeahead: bool,
}

impl Drop for Lines {
    fn drop(&mut self) {
        // The reader can still be waiting to echo characters on a busy terminal.
        if self.prompt.is_some() && !self.rx.is_closed() {
            line::Mode::restore_input();
        }
    }
}

impl Lines {
    pub(super) fn output<W: io::IsTerminal>(&self, writer: W) -> Output<W> {
        let prompt = self.prompt.as_ref().filter(|_| writer.is_terminal());
        Output(writer, prompt.cloned())
    }

    pub(super) fn renderer(&self) -> LineRenderer {
        LineRenderer::new(self.output(io::stdout()), self.output(io::stderr()))
    }

    pub(super) fn startup_notice(&self) -> crate::mcp::StartupNotice {
        let Output(_, prompt) = self.output(io::stderr());
        std::sync::Arc::new(move |message| {
            writeln!(Output(io::stderr(), prompt.clone()), "{message}").is_ok()
        })
    }

    pub(super) fn new(rx: UnboundedReceiver<io::Result<Submission>>, drop_typeahead: bool) -> Self {
        Self {
            rx,
            prompt: None,
            pasted: false,
            pasted_draft: false,
            failed: None,
            drop_typeahead,
        }
    }

    pub(super) fn open(interrupts: &mut crate::signals::Interrupts) -> io::Result<Self> {
        use std::io::IsTerminal as _;

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        // On Windows check before the thread starts reading the pipe.
        let mut lines = Self::new(rx, io::stdin().is_terminal());
        if lines.drop_typeahead {
            let prompt = line::Prompt::terminal();
            Self::interactive(tx, interrupts, prompt.clone())?;
            lines.prompt = Some(prompt);
        } else {
            std::thread::spawn(move || super::read_lines(io::stdin().lock(), &tx));
        }
        Ok(lines)
    }

    fn interactive(
        tx: UnboundedSender<io::Result<Submission>>,
        interrupts: &mut crate::signals::Interrupts,
        prompts: line::Prompt,
    ) -> io::Result<()> {
        let mode = line::Mode::start()?;
        // Keep the renderer's usual line endings where stty is available.
        #[cfg(unix)]
        let _ = crate::field::stty(&["opost", "onlcr"]);
        let keys = interrupts.keyboard();
        // The event reader borrows its stream across awaits. Keep it on one
        // thread and wake it on shutdown even when no more keys arrive.
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            let result = runtime.block_on(async {
                tokio::select! {
                    () = tx.closed() => Ok(()),
                    result = line::read(&tx, &keys, &prompts, suspend) => result,
                }
            });
            // Restore signal handling before reporting the end of input or a read error.
            drop(mode);
            if let Err(error) = result {
                let _ = tx.send(Err(error));
            }
        });
        Ok(())
    }

    fn dismiss_prompt(&self) -> io::Result<bool> {
        self.prompt
            .as_ref()
            .map_or(Ok(false), line::Prompt::dismiss)
    }

    fn refuse_paste(&self, line: &str) -> io::Result<()> {
        if let Some(editor) = &self.prompt {
            editor.dismiss_refused(line)?;
            if !line.is_empty() {
                return self.notice(text::PASTE_SAVED);
            }
        }
        self.notice(text::ANSWER_MANUALLY)
    }

    fn show_prompt(&mut self, prompt: &str, question: bool) -> io::Result<()> {
        use std::io::IsTerminal as _;

        let prompt = line::question(prompt, self.drop_typeahead && io::stdout().is_terminal());
        if let Some(current) = &self.prompt {
            self.pasted_draft = current.show(&prompt, question)?;
            return Ok(());
        }
        let mut stdout = self.output(io::stdout());
        stdout.write_all(prompt.as_bytes())?;
        stdout.flush()
    }

    pub(super) fn notice(&self, text: &str) -> io::Result<()> {
        writeln!(self.output(io::stderr()), "{text}")
    }

    pub(super) fn error(&self, why: impl std::fmt::Display) -> io::Result<()> {
        self.notice(&format!("{}: {why}", text::ERROR))
    }

    pub(super) fn say(&self, text: &str) -> io::Result<()> {
        writeln!(self.output(io::stdout()), "{text}")
    }

    pub(super) fn print_not_sent(&self, queue: &MessageQueue) -> io::Result<()> {
        if let Some(note) = not_sent(queue) {
            self.notice(&note)?;
        }
        Ok(())
    }

    pub(super) fn question<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        use std::io::IsTerminal as _;

        line::question(text, self.drop_typeahead && io::stderr().is_terminal())
    }

    /// A failed read acts like EOF, including while the engine is still answering.
    /// Report the error only when the dialogue ends.
    fn line(&mut self, read: io::Result<Submission>) -> Option<String> {
        match read {
            Ok(line) => {
                self.pasted = line.pasted;
                Some(line.text)
            }
            Err(error) => {
                self.failed = Some(error);
                None
            }
        }
    }

    pub(super) fn check(&mut self) -> io::Result<()> {
        self.failed.take().map_or(Ok(()), Err)
    }

    pub(super) fn buffered(&self) -> bool {
        self.drop_typeahead && !self.rx.is_empty()
    }

    fn discard_typeahead(&mut self) -> io::Result<bool> {
        let dropped = self.typeahead().len();
        if dropped > 0 {
            self.notice(&format!("{} {dropped}", text::TYPEAHEAD_DROPPED))?;
        }
        Ok(dropped > 0)
    }

    /// Takes the lines that were read but not consumed yet: they were typed before the question
    /// was printed and meant for something else, so they must not answer it.
    /// The end of input is kept.
    pub(super) fn typeahead(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        while self.drop_typeahead
            && self.failed.is_none()
            && let Ok(read) = self.rx.try_recv()
            && let Some(line) = self.line(read)
        {
            lines.push(line);
        }
        lines
    }

    /// The next line; `None` at the end of input.
    pub(super) async fn recv(&mut self) -> Option<String> {
        if self.failed.is_some() {
            return None;
        }
        let read = self.rx.recv().await?;
        self.line(read)
    }
}

impl Terminal {
    /// A line or Ctrl+C that came before the deadline wins.
    pub(super) async fn read_until(
        &mut self,
        prompt: &str,
        due: Option<Instant>,
        question: bool,
    ) -> io::Result<Read> {
        let read = self.read_prompt(prompt, due, question).await?;
        self.finish_read(read)
    }

    async fn read_prompt(
        &mut self,
        prompt: &str,
        due: Option<Instant>,
        question: bool,
    ) -> io::Result<Read> {
        self.lines.show_prompt(prompt, question)?;
        // Catch submissions between the earlier drain and opening the editor.
        if question && self.lines.prompt.is_some() {
            self.paste_open |= self.lines.discard_typeahead()?;
        }
        let read = tokio::select! {
            biased;
            line = self.lines.recv() => line.map_or(Read::Eof, Read::Line),
            () = self.interrupts.next() => Read::Interrupted,
            () = super::loops::sleep_until(due) => Read::Due,
        };
        Ok(read)
    }

    fn finish_read(&mut self, read: Read) -> io::Result<Read> {
        self.paste_open |= self.lines.dismiss_prompt()?;
        Ok(read)
    }

    pub(super) async fn read_line(&mut self, prompt: &str) -> io::Result<Read> {
        loop {
            let read = self.read_prompt(prompt, None, true).await?;
            if self.lines.pasted
                && let Read::Line(line) = &read
            {
                self.paste_open = false;
                self.lines.refuse_paste(line)?;
                continue;
            }
            return self.finish_read(read);
        }
    }

    /// A question outside a turn: lines typed before it are dropped first. Returns a line that may
    /// be an answer ([`Self::reply`]) or an empty one.
    pub(super) async fn ask(&mut self, prompt: &str) -> io::Result<Read> {
        self.ask_with_code(prompt, None).await
    }

    pub(super) async fn ask_with_code(
        &mut self,
        prompt: &str,
        code: Option<&str>,
    ) -> io::Result<Read> {
        self.paste_open |= self.lines.discard_typeahead()?;
        loop {
            let asked = now();
            let read = self.read_line(prompt).await?;
            let Read::Line(line) = &read else {
                return Ok(read);
            };
            match self.refusal_for(line, now().saturating_duration_since(asked), code) {
                Some(why) => self.lines.notice(why)?,
                None => return Ok(read),
            }
        }
    }

    // Only the send confirmation has a fresh code after discarding buffered lines.
    // A complete line containing just that code needs no second Enter. Never accept a suffix.
    fn refusal_for(
        &mut self,
        line: &str,
        after: Duration,
        code: Option<&str>,
    ) -> Option<&'static str> {
        if after >= ANSWER_DELAY && code == Some(line) {
            self.paste_open = false;
        }
        self.refusal(line, after)
    }

    /// Why the line read `after` the question of [`Self::ask`] is no answer whatever it says.
    fn refusal(&mut self, line: &str, after: Duration) -> Option<&'static str> {
        if line.trim().is_empty() {
            return None;
        }
        match self.reply(line, Some(()), after) {
            Reply::TooSoon => Some(text::ANSWER_TOO_SOON),
            Reply::EndOfPaste => Some(text::ANSWER_AFTER_TEXT),
            Reply::Answer(()) | Reply::Message | Reply::Again => None,
        }
    }

    pub(super) fn guard_approval(&mut self, decision: &Decision) {
        if decision.allows() || matches!(decision, Decision::ApprovePlan { .. }) {
            self.paste_open |= self.lines.pasted_draft;
        }
    }

    pub(super) fn approval_reply(
        &mut self,
        line: &str,
        decision: Option<Decision>,
        after: Duration,
    ) -> Reply<Decision> {
        if let Some(answer) = &decision {
            self.guard_approval(answer);
        }
        self.reply(line, decision, after)
    }

    /// [`reply`] at a terminal; a line of piped input either answers or does not.
    ///
    /// Even unmarked text can be a paste. Ask again if a possible answer
    /// follows a line which did not answer the question.
    pub(super) fn reply<A>(&mut self, line: &str, answer: Option<A>, after: Duration) -> Reply<A> {
        if !self.lines.drop_typeahead {
            return answer.map_or(Reply::Again, Reply::Answer);
        }
        let after_text = std::mem::take(&mut self.paste_open);
        match reply(line, answer, after, !self.typed.is_empty()) {
            Reply::Answer(_) if after_text => Reply::EndOfPaste,
            Reply::Answer(answer) => Reply::Answer(answer),
            other => {
                self.paste_open = true;
                other
            }
        }
    }
}

/// What a line typed at a question of a running turn is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Reply<A> {
    Answer(A),
    /// Meant for the model: it was begun before the question came.
    Message,
    /// Too soon after the question to be its answer.
    TooSoon,
    /// An answer, but it may be the end of a paste that began with the line before it.
    EndOfPaste,
    /// Not an answer.
    Again,
}

/// `answer`: what the line would answer; `after`: the time since the question; `composing`: a
/// `\` continuation was open when the question came. Several words are a message, one word that is
/// no answer is a slip of the keys.
pub(super) fn reply<A>(
    line: &str,
    answer: Option<A>,
    after: Duration,
    composing: bool,
) -> Reply<A> {
    let line = line.trim();
    match answer {
        Some(answer) if after >= ANSWER_DELAY => Reply::Answer(answer),
        Some(_) => Reply::TooSoon,
        None if line.is_empty() => Reply::Again,
        None if composing || line.contains(char::is_whitespace) => Reply::Message,
        None => Reply::Again,
    }
}

impl Repl {
    /// Lines typed before a question of a turn go where they were meant to.
    pub(super) fn keep_typeahead(&mut self) -> anyhow::Result<()> {
        for line in self.term.lines.typeahead() {
            self.typed_in_turn(&line)?;
        }
        Ok(())
    }

    /// A line typed while a turn runs.
    pub(super) fn typed_in_turn(&mut self, line: &str) -> anyhow::Result<()> {
        self.term.paste_open = true;
        if continue_line(&mut self.term.typed, line) {
            return Ok(());
        }
        let input = std::mem::take(&mut self.term.typed);
        if self.file_in_turn(&input)? {
            return Ok(());
        }
        let entry = match self.parse_line(&input) {
            Input::Empty => return Ok(()),
            // Before the parser's trim: only a `!` typed first is a command.
            _ if input.starts_with('!') => Queued::Command(input),
            Input::Text(text) | Input::Command(Command::Agents(Some(AgentsCommand::Run(text)))) => {
                Queued::Message(text)
            }
            Input::Command(command) => {
                if self.at_once(command)? {
                    return Ok(());
                }
                Queued::Command(input)
            }
        };
        self.renderer.close_line()?;
        self.term
            .lines
            .notice(&format!("{} {}", text::QUEUED, first_line(entry.shown())))?;
        self.session.handle.queue.push(entry);
        Ok(())
    }

    /// Carries out a command that does not wait for the end of the turn; `false`: it waits.
    fn at_once(&mut self, command: Command) -> anyhow::Result<bool> {
        let answer = match command {
            // The engine tells how it went.
            Command::Agents(Some(AgentsCommand::Ask)) => {
                self.send(Op::AgentsAsk)?;
                return Ok(true);
            }
            Command::Agents(Some(AgentsCommand::Show)) => {
                StatusFacts::new(&self.ctx, &self.session).agents()
            }
            Command::Agents(Some(AgentsCommand::NoAgent(why))) => why,
            Command::Trust(arg) => self.trust.run(&arg),
            Command::Mode(mode) => self.mode_in_turn(mode)?,
            Command::Ps(command) => self.session.background.command(command),
            Command::Goal(command) if command.at_once() => {
                sanitize(&self.loops.goal_command(command, super::now())).into_owned()
            }
            Command::Finish => naparnik_core::slash::FINISH_UNAVAILABLE.to_owned(),
            _ => return Ok(false),
        };
        self.renderer.close_line()?;
        self.term.lines.say(&answer)?;
        Ok(true)
    }

    pub(super) fn mode_in_turn(&mut self, mode: Option<PermissionMode>) -> anyhow::Result<String> {
        let Some(mode) = mode else {
            return Ok(text::REPL_MODE_USAGE.to_owned());
        };
        self.send(Op::SetMode { mode })?;
        self.mode = mode;
        let label = mode_label(mode, self.session.confirmations);
        Ok(format!("{} {label}", text::REPL_MODE_SET))
    }

    /// The renderer has seen the real result. The queue and scheduler also need
    /// to honor a late Ctrl+C. A shell command waits twice, first for its output.
    fn follow_up(&mut self, event: Event, done: bool) -> Event {
        if done
            && !matches!(event, Event::ToolCallFinished { .. })
            && std::mem::take(&mut self.interrupting)
            && matches!(event, Event::TurnCompleted { .. } | Event::Error { .. })
        {
            Event::TurnInterrupted
        } else {
            event
        }
    }

    /// Follows the queue through the events of a turn: says what the model got, and after a turn
    /// that was stopped gives back what was not sent.
    pub(super) fn queue_event(&mut self, event: Event, done: bool) -> anyhow::Result<Event> {
        let event = self.follow_up(event, done);
        if let Some(text) = self.deliveries.track(&event) {
            self.renderer.close_line()?;
            let mut out = self.term.lines.output(io::stderr());
            writeln!(out, "{} {}", text::QUEUE_SENT, first_line(text))?;
        }
        if matches!(event, Event::TurnInterrupted | Event::Error { .. }) {
            self.term.lines.print_not_sent(&self.session.handle.queue)?;
        }
        self.own_turn_ended(&event)?;
        Ok(event)
    }

    /// The input that waited for the end of the turn, shown as if it were typed now.
    pub(super) fn next_queued(&mut self) -> io::Result<Option<Typed>> {
        let Some(entry) = self.session.handle.queue.take_next() else {
            return Ok(None);
        };
        let mut out = self.term.lines.output(io::stdout());
        writeln!(out, "{}{}", text::REPL_PROMPT, sanitize(entry.shown()))?;
        Ok(Some(input_of(entry)))
    }
}

/// A message goes to the model whatever it begins with: only a command is parsed again.
fn input_of(entry: Queued) -> Typed {
    match entry {
        Queued::Message(text) => Typed::Message(text),
        Queued::Command(text) => Typed::Input(text),
    }
}

fn not_sent(queue: &MessageQueue) -> Option<String> {
    let entries = queue.take_all();
    let texts: Vec<String> = entries.iter().map(|e| e.shown().to_owned()).collect();
    (!texts.is_empty()).then(|| format!("{}\n{}", text::QUEUE_NOT_SENT, sanitize(&join(&texts))))
}

/// The first line of a text, with a mark when there is more.
fn first_line(text: &str) -> String {
    let mut lines = text.lines();
    let first = sanitize(lines.next().unwrap_or_default()).into_owned();
    if lines.next().is_some() {
        first + " …"
    } else {
        first
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_warnings_go_to_the_dialogue_writer() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut ctx = crate::context::Context::fixture(
            &tmp.path().canonicalize()?,
            "https://example.invalid",
            "fake-key-repl",
        )?;
        ctx.config.warnings = vec!["first".into(), "last".into()];
        let mut out = Output(Vec::new(), Some(line::Prompt::default()));
        ctx.write_warnings(&mut out)?;
        let label = text::WARNING;
        assert_eq!(out.0, format!("{label}: first\n{label}: last\n").as_bytes());
        Ok(())
    }

    #[test]
    fn flush_leaves_the_open_output_line_alone() -> io::Result<()> {
        let mut out = Output(Vec::new(), Some(line::Prompt::default()));
        io::Write::flush(&mut out)?;
        assert!(out.0.is_empty());
        io::Write::write_all(&mut out, b"reply")?;
        io::Write::flush(&mut out)?;
        assert_eq!(out.0, b"reply");
        io::Write::write_fmt(&mut out, format_args!(" {}\n", 2))?;
        assert_eq!(out.0, b"reply 2\n");
        Ok(())
    }

    #[test]
    fn what_was_begun_before_a_question_does_not_answer_it() {
        let yes = || Some(Decision::Allow);
        let early = ANSWER_DELAY - Duration::from_millis(1);
        for (line, decision, after, composing, expected) in [
            ("y", yes(), early, false, Reply::TooSoon),
            (
                "y",
                yes(),
                ANSWER_DELAY,
                false,
                Reply::Answer(Decision::Allow),
            ),
            ("не трогай тесты", None, early, false, Reply::Message),
            ("не трогай тесты", None, ANSWER_DELAY, false, Reply::Message),
            ("yy", None, ANSWER_DELAY, false, Reply::Again),
            ("конец", None, ANSWER_DELAY, true, Reply::Message),
            ("", None, early, true, Reply::Again),
        ] {
            assert_eq!(
                reply(line, decision, after, composing),
                expected,
                "{line:?}"
            );
        }
    }

    fn terminal(drop_typeahead: bool) -> Terminal {
        let (_, rx) = tokio::sync::mpsc::unbounded_channel();
        Terminal {
            lines: Lines::new(rx, drop_typeahead),
            interrupts: crate::signals::Interrupts::new().unwrap(),
            presses: crate::commands::repl::IdlePresses::new(),
            typed: String::new(),
            paste_open: false,
        }
    }

    async fn dialogue(root: &std::path::Path) -> anyhow::Result<Repl> {
        dialogue_at(root, "https://example.invalid").await
    }

    async fn dialogue_at(root: &std::path::Path, base: &str) -> anyhow::Result<Repl> {
        use naparnik_tui::notify::LineSignals;

        use crate::commands::repl::{background, loops};
        use crate::commands::trust::TrustCommand;
        use crate::context::Context;
        use crate::session::{self, Mcp, Setup, Source};

        let ctx = Context::fixture(root, base, "fake-key-repl")?;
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
        let term = terminal(true);
        let session = session::start(
            &ctx,
            setup,
            source,
            Mcp::StartLine(term.lines.startup_notice()),
        )
        .await?;
        Ok(Repl {
            trust: TrustCommand::new(&ctx),
            loops: loops::scheduler(&ctx, &session),
            retention: session::start_retention(&ctx, &session),
            watch: background::Watch::over(&session, &ctx, &Default::default()),
            mode: session.mode,
            ctx,
            setup,
            session,
            renderer: term.lines.renderer(),
            term,
            signals: LineSignals::stdout(None),
            deliveries: Default::default(),
            interrupting: false,
            conversation: None,
            status: None,
            usage: None,
            eof: false,
            git: None,
        })
    }

    #[tokio::test]
    async fn interrupts_cancel_the_session_list_and_fork_in_place() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(tmp.path()).await?;
        let before = repl.session.session_id.clone();
        let keys = repl.term.interrupts.keyboard();
        keys.send(())?;
        repl.resume("").await?;
        assert_eq!(repl.term.interrupts.presses(), 1);
        keys.send(())?;
        repl.session_command(naparnik_core::slash::Command::Fork)
            .await?;
        assert_eq!(repl.term.interrupts.presses(), 2);
        assert_eq!(repl.session.session_id, before);
        assert!(!repl.eof);
        repl.session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_interrupted_switch_keeps_the_current_session() -> anyhow::Result<()> {
        use naparnik_core::session::{JournalWriter, SessionMeta};

        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(tmp.path()).await?;
        let before = repl.session.session_id.clone();
        let meta = SessionMeta::new(
            repl.ctx.cwd.clone(),
            repl.ctx.config.project_root.clone(),
            repl.ctx.config.settings.base_url.clone(),
        );
        let data = &repl.ctx.dirs.data;
        drop(JournalWriter::create(data, &meta)?);
        let locked = crate::history::by_id(data, &meta.session_id)?;
        repl.term.interrupts.keyboard().send(())?;
        repl.switch(locked).await?;
        assert_eq!(repl.session.session_id, before);
        assert_eq!(repl.term.interrupts.presses(), 1);
        repl.session.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn buffered_lines_cannot_send_the_first_line_with_saved_consent() -> anyhow::Result<()> {
        use crate::attachments::client_with_consent;
        use naparnik_core::config::attachment_consent::Choice;
        use naparnik_core::permissions::attachments::CheckedAttachment;
        use naparnik_core::slash::FileCommand;

        let tmp = tempfile::tempdir()?;
        let server = naparnik_testkit::MockServer::start();
        let mut repl = dialogue_at(&tmp.path().canonicalize()?, &server.url()).await?;
        let bytes = b"GIF89a\x02\0\x03\0\0\0\0";
        std::fs::write(repl.ctx.cwd.join("map.gif"), bytes)?;
        let file = CheckedAttachment::picture("map.gif", bytes.to_vec())?;
        let (_, consent) = client_with_consent(&repl.ctx, repl.ctx.key()?)?;
        consent
            .question(&[std::sync::Arc::new(file)])
            .unwrap()
            .answer(Choice::Allow)?;
        repl.term.lines.drop_typeahead = false;
        repl.file_command(FileCommand::Add("map.gif".into()))
            .await?;
        assert!(!repl.session.uploads.lock().await.is_empty());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        repl.term.lines = Lines::new(rx, true);
        tx.send(Ok("second line".into()))?;
        tx.send(Ok("yes".into()))?;
        drop(tx);
        assert!(repl.file_input("first line").await?);
        assert!(repl.term.paste_open);
        assert_eq!(
            repl.term.refusal("tail of paste1234", ANSWER_DELAY),
            Some(text::ANSWER_AFTER_TEXT)
        );
        assert_eq!(repl.term.refusal("1234", ANSWER_DELAY), None);
        assert!(server.received().is_empty());
        assert!(!repl.session.uploads.lock().await.is_empty());
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn escape_interrupts_only_while_sending_files() -> anyhow::Result<()> {
        use naparnik_core::engine::AttachmentDraft;

        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        let (ops, mut received) = tokio::sync::mpsc::unbounded_channel();
        let engine = std::mem::replace(&mut repl.session.handle.ops, ops);
        repl.typed_in_turn("\x1b")?;
        assert!(received.is_empty());
        assert!(repl.session.handle.queue.snapshot().is_empty());
        let draft = AttachmentDraft::new("question".into(), Vec::new());
        repl.session.handle.submit_attachments(draft).unwrap();
        assert_eq!(received.try_recv()?, Op::SubmitAttachments);
        repl.typed_in_turn("\x1b")?;
        assert_eq!(received.try_recv()?, Op::Interrupt);
        repl.session.handle.ops = engine;
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn path_like_lines_keep_their_normal_place_in_the_queue() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        let command = "/my-command docs/spec.pdf";
        for path in ["/folder/a.pdf", "/folder/image.bmp", r"/docs/my\ scan.pdf"] {
            assert!(repl.file_input(path).await?);
            repl.typed_in_turn(path)?;
        }
        let messages = [
            "~/in.csv сделай out.xlsx",
            r"C:\Базы\Торговля выгрузи остатки в отчёт.xlsx",
            "~/project найди отчёт.docx",
            r"C:\data\in.csv преобразуй в out\b.xlsx",
            "/Users/example/project найди отчёт.docx",
            "/docs/in.csv сделай out.xlsx",
            "see ~/one.pdf",
        ];
        for line in messages {
            assert_eq!(repl.parse_line(line), Input::Text(line.into()));
        }
        for line in messages.into_iter().chain([command]) {
            assert!(!repl.file_input(line).await?);
            repl.typed_in_turn(line)?;
        }
        let mut expected: Vec<_> = messages
            .into_iter()
            .map(|line| Queued::Message(line.into()))
            .collect();
        expected.push(Queued::Command(command.into()));
        assert_eq!(repl.session.handle.queue.snapshot(), expected);
        let file = tmp.path().join("v1.2 final.report.pdf");
        std::fs::write(&file, b"sample")?;
        let draft = format!("\"{}\"\n", file.display());
        use std::io::IsTerminal as _;
        assert_eq!(repl.file_input(&draft).await?, io::stdout().is_terminal());
        assert!(repl.session.uploads.lock().await.is_empty());
        repl.term = terminal(false);
        assert!(repl.file_input("/docs/project найди отчёт.docx").await?);
        assert!(!repl.file_input(draft.trim()).await?);
        for path in [r"C:\docs\my scan.pdf", "'/docs/my scan.pdf'", "~/one.pdf"] {
            assert!(!repl.file_input(path).await?);
        }
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_attachment_path_read_ends_the_dialogue() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        let (input, lines) = tokio::sync::mpsc::unbounded_channel();
        repl.term.lines = Lines::new(lines, false);
        input.send(Ok("/attach".into()))?;
        input.send(Err(io::ErrorKind::ConnectionReset.into()))?;
        drop(input);
        let error = repl.run().await.unwrap_err();
        assert_eq!(
            error.downcast::<io::Error>()?.kind(),
            io::ErrorKind::ConnectionReset
        );
        assert!(repl.eof);
        assert!(repl.session.uploads.lock().await.is_empty());
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn ctrl_c_at_the_end_of_a_turn_stops_the_queue_and_goal() -> anyhow::Result<()> {
        use naparnik_core::loops::{GoalCommand, RunOutcome};
        use tokio::sync::mpsc::unbounded_channel;

        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        let keys = repl.term.interrupts.keyboard();
        let (input, lines) = unbounded_channel();
        repl.term.lines = Lines::new(lines, true);
        let (ops, mut sent) = unbounded_channel();
        let engine = std::mem::replace(&mut repl.session.handle.ops, ops);
        let (events, rx) = unbounded_channel();
        repl.session.handle.events = rx;
        let completed = Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 1,
            stopped_by_user: false,
        };
        let failed = Event::Error {
            rate_limit: None,
            kind: naparnik_api::ErrorKind::Network,
            message: "нет связи".into(),
        };
        for end in [completed, failed] {
            for interrupt in [true, false] {
                repl.loops
                    .goal_command(GoalCommand::Set("goal".into()), now());
                assert!(repl.loops.has_goal());
                repl.typed_in_turn("next")?;
                input.send(Ok("also ready".into()))?;
                // Ctrl+C and the engine's final event can both be ready.
                if interrupt {
                    keys.send(())?;
                }
                events.send(end.clone())?;
                let wait = repl.wait(|e| RunOutcome::of(e).is_some());
                let outcome = tokio::time::timeout(Duration::from_secs(5), wait).await??;
                assert!(!repl.term.lines.buffered());
                if interrupt {
                    assert_eq!(sent.try_recv()?, Op::Interrupt);
                    assert_eq!(outcome, Event::TurnInterrupted);
                    assert!(repl.next_queued()?.is_none());
                    assert!(!repl.loops.has_goal());
                } else {
                    assert_eq!(outcome, end);
                    assert!(repl.loops.has_goal());
                    assert_eq!(
                        repl.next_queued()?.is_some(),
                        matches!(end, Event::TurnCompleted { .. })
                    );
                }
            }
        }
        repl.session.handle.ops = engine;
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn ctrl_c_during_a_reset_lookup_stops_the_goal() -> anyhow::Result<()> {
        use naparnik_core::loops::{GoalCommand, RunOutcome};
        use naparnik_testkit::{Expectation, MockResponse, MockServer};

        let tmp = tempfile::tempdir()?;
        let server = MockServer::start();
        let response = MockResponse::empty(200).delay(Duration::from_secs(3));
        server.expect_request(Expectation::get("/public/v1/budget").respond(response));
        let mut repl = dialogue_at(&tmp.path().canonicalize()?, &server.url()).await?;
        let keys = repl.term.interrupts.keyboard();
        repl.loops
            .goal_command(GoalCommand::Set("goal".into()), now());
        let (events, rx) = tokio::sync::mpsc::unbounded_channel();
        repl.session.handle.events = rx;
        events.send(Event::Error {
            rate_limit: None,
            kind: naparnik_api::ErrorKind::BudgetExceeded,
            message: "budget".into(),
        })?;
        let press = async {
            while server.received().is_empty() {
                tokio::task::yield_now().await;
            }
            keys.send(()).unwrap();
        };
        let wait = repl.wait(|e| RunOutcome::of(e).is_some());
        let (event, ()) =
            tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(wait, press) })
                .await?;
        assert_eq!(event?, Event::TurnInterrupted);
        assert!(!repl.loops.has_goal());
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn shell_keeps_ctrl_c_until_the_turn_ends() -> anyhow::Result<()> {
        use naparnik_core::protocol::CallStatus;
        use tokio::sync::mpsc::unbounded_channel;

        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        let (ops, mut sent) = unbounded_channel();
        let engine = std::mem::replace(&mut repl.session.handle.ops, ops);
        let (events, rx) = unbounded_channel();
        repl.session.handle.events = rx;
        repl.typed_in_turn("next")?;
        repl.term.interrupts.keyboard().send(())?;
        events.send(Event::ToolCallFinished {
            call_id: "shell".into(),
            status: CallStatus::Ok,
            output_preview: "done".into(),
            missing: false,
        })?;
        events.send(Event::TurnCompleted {
            last_message_uuid: None,
            denied_calls: 0,
            executed_calls: 1,
            stopped_by_user: false,
        })?;
        tokio::time::timeout(Duration::from_secs(5), repl.shell("!echo done")).await??;
        assert!(matches!(sent.try_recv()?, Op::UserCommand { .. }));
        assert_eq!(sent.try_recv()?, Op::Interrupt);
        assert!(repl.next_queued()?.is_none());
        assert!(!repl.interrupting);
        repl.session.handle.ops = engine;
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_read_waits_for_turn_completion() -> anyhow::Result<()> {
        use futures_util::FutureExt as _;
        use tokio::sync::mpsc::unbounded_channel;

        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        let (input, lines) = unbounded_channel();
        repl.term.lines = Lines::new(lines, true);
        let (ops, mut sent) = unbounded_channel();
        let engine = std::mem::replace(&mut repl.session.handle.ops, ops);
        let (events, rx) = unbounded_channel();
        repl.session.handle.events = rx;
        events.send(Event::SessionStarted {
            session_id: "s1".into(),
            conversation_uuid: None,
            cwd: repl.ctx.cwd.clone(),
        })?;
        input.send(Ok("go".into()))?;
        {
            let mut run = Box::pin(repl.run());
            assert!(run.as_mut().now_or_never().is_none());
            assert!(matches!(sent.try_recv()?, Op::UserInput { .. }));
            input.send(Err(io::ErrorKind::ConnectionReset.into()))?;
            drop(input);
            assert!(run.as_mut().now_or_never().is_none());
            events.send(Event::TurnCompleted {
                last_message_uuid: Some("a1".into()),
                denied_calls: 0,
                executed_calls: 1,
                stopped_by_user: false,
            })?;
            let error = tokio::time::timeout(Duration::from_secs(5), run)
                .await?
                .unwrap_err();
            assert_eq!(
                error.downcast::<io::Error>()?.kind(),
                io::ErrorKind::ConnectionReset
            );
        }
        assert!(sent.is_empty());
        assert!(repl.session.handle.events.is_empty());
        repl.session.handle.ops = engine;
        repl.session.close().await;
        repl.retention.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_trust_question_reports_a_failed_read() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut ctx = crate::context::Context::fixture(
            &tmp.path().canonicalize()?,
            "https://example.invalid",
            "fake-key-trust",
        )?;
        let mut term = terminal(false);
        let (input, lines) = tokio::sync::mpsc::unbounded_channel();
        term.lines = Lines::new(lines, false);
        input.send(Err(io::ErrorKind::ConnectionReset.into()))?;
        drop(input);
        let error = super::super::ask_trust(&mut ctx, &mut term)
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast::<io::Error>()?.kind(),
            io::ErrorKind::ConnectionReset
        );
        Ok(())
    }

    #[tokio::test]
    async fn mode_changes_during_the_turn_without_entering_the_queue() -> anyhow::Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        let queue = repl.session.handle.queue.clone();
        // Capture the operations before the engine can take them.
        let (ops, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let engine = std::mem::replace(&mut repl.session.handle.ops, ops);
        repl.observe(&Event::TurnStarted);

        repl.typed_in_turn("/mode plan")?;
        let mode = PermissionMode::Plan;
        assert_eq!(sent.try_recv()?, Op::SetMode { mode });
        assert_eq!(repl.mode, mode);
        assert!(queue.snapshot().is_empty());

        repl.typed_in_turn("/mode")?;
        assert!(sent.is_empty());
        assert_eq!(repl.mode, mode);
        assert!(queue.snapshot().is_empty());

        repl.typed_in_turn("/status")?;
        repl.typed_in_turn("/mode full-auto")?;
        let mode = PermissionMode::FullAuto;
        assert_eq!(sent.try_recv()?, Op::SetMode { mode });
        assert!(sent.is_empty());
        assert_eq!(repl.mode, mode);
        assert_eq!(queue.snapshot(), [Queued::Command("/status".into())]);

        repl.session.handle.ops = engine;
        repl.session.close().await;
        repl.retention.finish().await;
        Ok(())
    }

    /// The terminal hands over the last line of a paste with the next Enter, long after the rest.
    #[tokio::test]
    async fn a_complete_paste_allows_the_first_fresh_code_only_after_the_prompt() {
        let mut term = terminal(true);
        term.paste_open = true;
        assert_eq!(
            term.refusal_for("1234", Duration::ZERO, Some("1234")),
            Some(text::ANSWER_TOO_SOON)
        );
        assert_eq!(term.refusal_for("1234", ANSWER_DELAY, Some("1234")), None);
        assert!(!term.paste_open);
        term.paste_open = true;
        assert_eq!(
            term.refusal_for("tail1234", ANSWER_DELAY, Some("1234")),
            Some(text::ANSWER_AFTER_TEXT)
        );
        assert_eq!(term.refusal_for("1234", ANSWER_DELAY, Some("1234")), None);
    }

    #[tokio::test]
    async fn an_approval_comment_accepts_confirmed_text() -> io::Result<()> {
        let mut term = terminal(true);
        let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
        term.lines = Lines::new(lines, true);
        let comment = "проверь ещё раз\nперед записью";
        for line in ["/research example", comment] {
            tx.send(Ok(naparnik_tui::terminal::line::Submission {
                text: line.to_owned(),
                pasted: true,
            }))
            .unwrap();
        }
        drop(tx);
        assert!(matches!(term.read_approval_comment().await?, Read::Line(s) if s == comment));
        Ok(())
    }

    #[tokio::test]
    async fn a_pasted_draft_requests_a_repeat() {
        let mut term = terminal(true);
        let plan = |mode| Decision::ApprovePlan { mode };
        for (key, decision) in [
            ("y", Decision::Allow),
            ("a", Decision::AllowAlways),
            ("1", plan(PermissionMode::Ask)),
            ("2", plan(PermissionMode::AutoEdit)),
        ] {
            term.lines.pasted_draft = true;
            let answer = term.approval_reply(key, Some(decision), ANSWER_DELAY);
            assert_eq!(answer, Reply::EndOfPaste);
        }
        term.lines.pasted_draft = false;
        assert_eq!(
            term.approval_reply("2", Some(plan(PermissionMode::AutoEdit)), ANSWER_DELAY),
            Reply::Answer(plan(PermissionMode::AutoEdit))
        );
        let deny = || Some(Decision::Deny { comment: None });
        term.lines.pasted_draft = true;
        let choice = || Decision::Answer { text: "x".into() };
        assert_eq!(
            term.approval_reply("1", Some(choice()), ANSWER_DELAY),
            Reply::Answer(choice())
        );
        assert_eq!(
            term.approval_reply("n", deny(), ANSWER_DELAY),
            Reply::Answer(Decision::Deny { comment: None })
        );
        term.paste_open = true;
        assert_eq!(
            term.approval_reply("n", deny(), ANSWER_DELAY),
            Reply::EndOfPaste
        );
    }

    #[tokio::test]
    async fn a_plan_waits_for_the_repeated_choice_before_changing_mode() -> anyhow::Result<()> {
        use futures_util::FutureExt as _;
        use naparnik_core::user_question::UserQuestion;

        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        repl.mode = PermissionMode::Plan;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        repl.term.lines = Lines::new(rx, true);
        repl.term.lines.pasted_draft = true;
        let event = Event::Question {
            request_id: 7,
            call_id: None,
            question: UserQuestion::Plan { plan: "x".into() },
        };
        let mut answer = Box::pin(repl.answer_request(&event));
        assert!(answer.as_mut().now_or_never().is_none());
        tokio::time::sleep(ANSWER_DELAY + Duration::from_millis(100)).await;
        tx.send(Ok("2".into()))?;
        drop(tx);
        assert_eq!(answer.await?, Some(Op::Interrupt));
        assert_eq!(repl.mode, PermissionMode::Plan);
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_repeat_after_a_comment_explains_when_to_answer() -> io::Result<()> {
        let mut term = terminal(true);
        let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
        term.lines = Lines::new(lines, true);
        term.paste_open = true;
        tx.send(Ok("comment".into())).unwrap();
        assert!(matches!(term.read_approval_comment().await?, Read::Line(s) if s == "comment"));
        let after = Duration::from_secs(2);
        let notice = term.refusal("y", after).unwrap();
        assert!(notice.contains("около двух секунд"));
        assert_eq!(term.refusal("y", after), None);
        Ok(())
    }

    #[tokio::test]
    async fn refused_pastes_return_to_the_draft_after_a_permission_answer() -> anyhow::Result<()> {
        use naparnik_core::protocol::ApprovalKind;

        let event = Event::ApprovalRequested {
            request_id: 7,
            call_id: Some("c1".into()),
            kind: ApprovalKind::Tool,
            summary: "edit example".into(),
            risk: None,
            reason: None,
            preview: None,
            agent: None,
            reads_outside: Vec::new(),
            always: None,
        };
        for lines in [&["one two"][..], &["y"], &["one\ntwo ", "y"]] {
            refused_at(&event, lines, "y", Decision::Allow).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_pasted_plan_choice_returns_after_a_different_choice() -> anyhow::Result<()> {
        use naparnik_core::user_question::UserQuestion;

        let event = Event::Question {
            request_id: 7,
            call_id: None,
            question: UserQuestion::Plan { plan: "x".into() },
        };
        let decision = Decision::ApprovePlan {
            mode: PermissionMode::Ask,
        };
        refused_at(&event, &["2"], "1", decision).await
    }

    async fn refused_at(
        event: &Event,
        pastes: &[&str],
        key: &str,
        decision: Decision,
    ) -> anyhow::Result<()> {
        use futures_util::FutureExt as _;
        use tokio::sync::mpsc::unbounded_channel;

        let tmp = tempfile::tempdir()?;
        let mut repl = dialogue(&tmp.path().canonicalize()?).await?;
        if matches!(event, Event::Question { .. }) {
            repl.mode = PermissionMode::Plan;
        }
        let (tx, rx) = unbounded_channel();
        let prompt = line::Prompt::default();
        repl.term.lines = Lines::new(rx, true);
        repl.term.lines.prompt = Some(prompt.clone());
        let queue = repl.session.handle.queue.clone();
        let (ops, sent) = unbounded_channel();
        let engine = std::mem::replace(&mut repl.session.handle.ops, ops);
        let mut answer = Box::pin(repl.answer_request(event));
        assert!(answer.as_mut().now_or_never().is_none());
        // A pasted choice would otherwise be old enough to allow the call.
        tokio::time::sleep(ANSWER_DELAY + Duration::from_millis(100)).await;
        for text in pastes {
            tx.send(Ok(Submission {
                text: (*text).to_owned(),
                pasted: true,
            }))?;
            assert!(answer.as_mut().now_or_never().is_none());
            assert!(sent.is_empty() && queue.snapshot().is_empty());
        }
        tx.send(Ok(key.into()))?;
        drop(tx);
        let expected = Op::Approval {
            request_id: 7,
            decision,
        };
        assert_eq!(answer.await?, Some(expected));
        assert!(sent.is_empty() && queue.snapshot().is_empty());
        // A completed output line redraws the actual editor below it.
        let mut out = Vec::new();
        prompt.write_output(&mut out, b"done\n")?;
        assert!(out.ends_with(pastes.concat().replace('\n', "\r\n").as_bytes()));
        repl.session.handle.ops = engine;
        repl.session.close().await;
        repl.retention.finish().await;
        repl.watch.finish().await;
        Ok(())
    }

    #[tokio::test]
    async fn even_a_confirmed_paste_is_not_a_dialog_answer() -> io::Result<()> {
        let mut term = terminal(true);
        let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
        term.lines = Lines::new(lines, true);
        for line in ["y", "a", "/quit", "1234", ""] {
            tx.send(Ok(naparnik_tui::terminal::line::Submission {
                text: line.to_owned(),
                pasted: true,
            }))
            .unwrap();
        }
        tx.send(Ok("n".into())).unwrap();
        drop(tx);
        assert!(matches!(term.read_line("").await?, Read::Line(s) if s == "n"));
        Ok(())
    }

    #[tokio::test]
    async fn the_end_of_a_paste_does_not_answer() {
        let mut term = terminal(true);
        let late = ANSWER_DELAY * 4;
        let mut typed = |line: &str, after| {
            let answer = (line == "y").then_some(());
            term.reply(line, answer, after)
        };
        assert_eq!(typed("y", late), Reply::Answer(()));
        for (first, taken) in [
            ("не трогай тесты", Reply::Message),
            ("тесты", Reply::Again),
            ("", Reply::Again),
        ] {
            assert_eq!(typed(first, late), taken, "{first:?}");
            assert_eq!(typed("y", late), Reply::EndOfPaste, "{first:?}");
            assert_eq!(typed("y", late), Reply::Answer(()), "{first:?}");
        }
        assert_eq!(typed("y", Duration::ZERO), Reply::TooSoon);
        assert_eq!(typed("y", late), Reply::EndOfPaste);
        assert_eq!(typed("y", late), Reply::Answer(()));
    }

    /// The questions outside a turn: trust, `/resume`, `/rewind`.
    #[tokio::test]
    async fn a_question_outside_a_turn_refuses_the_end_of_a_paste_too() {
        let mut term = terminal(true);
        let late = ANSWER_DELAY;
        let soon = Duration::ZERO;
        assert_eq!(term.refusal("y", soon), Some(text::ANSWER_TOO_SOON));
        assert_eq!(term.refusal("y", late), Some(text::ANSWER_AFTER_TEXT));
        assert_eq!(term.refusal("y", late), None);
        // An empty line cancels at once.
        assert_eq!(term.refusal("", soon), None);
        // Piped input is a script: its lines answer in order.
        let mut piped = terminal(false);
        piped.paste_open = true;
        assert_eq!(piped.refusal("y", soon), None);
        assert_eq!(piped.reply("y", Some(()), soon), Reply::Answer(()));
    }

    /// ` !cmd` is text by its first space; the parser trims it before it is queued.
    #[test]
    fn a_queued_message_never_becomes_a_command() {
        for line in [" !git status", " не команда"] {
            let Input::Text(text) =
                naparnik_core::slash::parse_input_with(line, &Default::default())
            else {
                panic!("{line:?} is not a text");
            };
            let typed = input_of(Queued::Message(text));
            assert!(
                matches!(&typed, Typed::Message(text) if text == line.trim()),
                "{line:?}"
            );
        }
        let typed = input_of(Queued::Command("!git status".to_owned()));
        assert!(matches!(&typed, Typed::Input(text) if text == "!git status"));
    }

    /// What `/fork`, `/resume` and `/rewind` leave behind, commands included.
    #[test]
    fn what_is_not_sent_is_named_in_full_and_leaves_the_queue() {
        let queue = MessageQueue::default();
        assert_eq!(not_sent(&queue), None);
        queue.push(Queued::Message("раз\nдва\x1b".to_owned()));
        queue.push(Queued::Command("/status".to_owned()));
        let note = format!("{}\nраз\nдва\\x1b\n\n/status", text::QUEUE_NOT_SENT);
        assert_eq!(not_sent(&queue), Some(note));
        assert!(queue.snapshot().is_empty());
    }

    #[test]
    fn a_long_text_is_named_by_its_first_line() {
        assert_eq!(first_line("one"), "one");
        assert_eq!(first_line("one\x1b\ntwo"), "one\\x1b …");
    }
}
