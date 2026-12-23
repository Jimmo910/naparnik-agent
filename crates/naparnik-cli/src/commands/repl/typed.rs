//! Lines typed while a turn runs. At a terminal they wait in the session's queue
//! ([`naparnik_core::queue`]): the engine takes messages from it within the turn, the rest goes
//! after it, and nothing typed for the model answers a question. Piped input is a script: its
//! lines are read in order, by the questions too.

use std::time::Duration;

use naparnik_core::display::sanitize;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::queue::{MessageQueue, Queued, join};
use naparnik_core::slash::{AgentsCommand, Command, Input, parse_input_with};
use tokio::sync::mpsc::UnboundedReceiver;

use super::{Read, Repl, Terminal, continue_line};
use crate::status::StatusFacts;
use crate::text;

/// A line that comes sooner than this after a question was begun before it could be read (as
/// `ANSWER_DELAY` of the TUI).
const ANSWER_DELAY: Duration = Duration::from_millis(500);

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

/// Lines of stdin, read on a thread ahead of the questions that consume them.
pub(super) struct Lines {
    pub(super) rx: UnboundedReceiver<String>,
    /// Stdin is a terminal: lines typed before a question appeared do not answer it. Piped input
    /// is a script whose lines are meant in order, so it is kept.
    pub(super) drop_typeahead: bool,
}

impl Lines {
    /// Takes the lines that were read but not consumed yet: they were typed before the question
    /// was printed and meant for something else, so they must not answer it.
    /// The end of input is kept.
    pub(super) fn typeahead(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        while self.drop_typeahead
            && let Ok(line) = self.rx.try_recv()
        {
            lines.push(line);
        }
        lines
    }

    /// The next line; `None` at the end of input.
    pub(super) async fn recv(&mut self) -> Option<String> {
        self.rx.recv().await
    }
}

impl Terminal {
    /// A question outside a turn: lines typed before it are dropped first.
    pub(super) async fn ask(&mut self, prompt: &str) -> Read {
        let dropped = self.lines.typeahead().len();
        if dropped > 0 {
            eprintln!("{} {dropped}", text::TYPEAHEAD_DROPPED);
        }
        self.read_line(prompt).await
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
    /// [`reply`] at a terminal; a line of piped input either answers or does not.
    pub(super) fn reply<A>(&self, line: &str, answer: Option<A>, after: Duration) -> Reply<A> {
        if self.term.lines.drop_typeahead {
            return reply(line, answer, after, !self.term.typed.is_empty());
        }
        answer.map_or(Reply::Again, Reply::Answer)
    }

    /// Lines typed before a question of a turn go where they were meant to.
    pub(super) fn keep_typeahead(&mut self) -> anyhow::Result<()> {
        for line in self.term.lines.typeahead() {
            self.typed_in_turn(&line)?;
        }
        Ok(())
    }

    /// A line typed while a turn runs.
    pub(super) fn typed_in_turn(&mut self, line: &str) -> anyhow::Result<()> {
        if continue_line(&mut self.term.typed, line) {
            return Ok(());
        }
        let input = std::mem::take(&mut self.term.typed);
        let entry = match parse_input_with(&input, &self.session.workmate) {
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
        eprintln!("{} {}", text::QUEUED, first_line(entry.shown()));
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
            Command::Ps(command) => self.session.background.command(command),
            Command::Goal(command) if command.at_once() => {
                sanitize(&self.loops.goal_command(command, super::now())).into_owned()
            }
            Command::Finish => naparnik_core::slash::FINISH_UNAVAILABLE.to_owned(),
            _ => return Ok(false),
        };
        self.renderer.close_line()?;
        println!("{answer}");
        Ok(true)
    }

    /// Follows the queue through the events of a turn: says what the model got, and after a turn
    /// that was stopped gives back what was not sent.
    pub(super) fn queue_event(&mut self, event: &Event) -> anyhow::Result<()> {
        if let Some(text) = self.deliveries.track(event) {
            self.renderer.close_line()?;
            eprintln!("{} {}", text::QUEUE_SENT, first_line(text));
        }
        if matches!(event, Event::TurnInterrupted | Event::Error { .. }) {
            print_not_sent(&self.session.handle.queue);
        }
        self.own_turn_ended(event);
        Ok(())
    }

    /// The input that waited for the end of the turn, shown as if it were typed now.
    pub(super) fn next_queued(&mut self) -> Option<Typed> {
        let entry = self.session.handle.queue.take_next()?;
        println!("{}{}", text::REPL_PROMPT, sanitize(entry.shown()));
        Some(input_of(entry))
    }
}

/// A message goes to the model whatever it begins with: only a command is parsed again.
fn input_of(entry: Queued) -> Typed {
    match entry {
        Queued::Message(text) => Typed::Message(text),
        Queued::Command(text) => Typed::Input(text),
    }
}

/// Empties `queue` and prints what was in it: the user sends it again or not.
pub(super) fn print_not_sent(queue: &MessageQueue) {
    if let Some(note) = not_sent(queue) {
        eprintln!("{note}");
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
    use naparnik_core::protocol::Decision;

    use super::*;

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

    /// ` !cmd` is text by its first space; the parser trims it before it is queued.
    #[test]
    fn a_queued_message_never_becomes_a_command() {
        for line in [" !git status", " не команда"] {
            let Input::Text(text) = parse_input_with(line, &Default::default()) else {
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
