//! What the user types while a turn runs. The front end puts it into the [`MessageQueue`] of
//! [`crate::engine::EngineHandle`]; the engine takes the messages at the front after the running
//! tool calls (`engine::steer`), and whatever is left when the turn ends is the front end's again.
//! One shared queue, not ops: a message taken back for editing cannot be on its way to the model.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::prompts::{shown, typed_words};
use crate::protocol::Event;

/// An entry of the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Queued {
    /// Text for the model.
    Message(String),
    /// A command of the front end: it waits for the end of the turn, and so does all behind it.
    Command(String),
}

impl Queued {
    pub fn text(&self) -> &str {
        match self {
            Self::Message(text) | Self::Command(text) => text,
        }
    }

    /// What the user typed: of a command sent with a text of the program, its line.
    pub fn shown(&self) -> &str {
        shown(self.text())
    }
}

/// A message taken from the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    /// The words the user typed, when the front end told them from pasted ones
    /// ([`Op::Typed`](crate::protocol::Op::Typed)).
    pub typed: Option<String>,
}

/// Determine the visible prefix once. Finding the command and schema markers scans the text.
#[derive(Debug)]
struct Entry {
    item: Queued,
    typed: Option<String>,
    shown_bytes: usize,
}

impl Entry {
    fn new(item: Queued, typed: Option<String>) -> Self {
        let shown_bytes = item.shown().len();
        Self {
            item,
            typed,
            shown_bytes,
        }
    }
}

type Entries = VecDeque<Entry>;

/// The queue of one session; clones share it.
#[derive(Debug, Clone, Default)]
pub struct MessageQueue(Arc<Mutex<Entries>>);

impl MessageQueue {
    fn entries(&self) -> MutexGuard<'_, Entries> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn push(&self, entry: Queued) {
        self.push_typed(entry, None);
    }

    /// [`Self::push`] with [`Message::typed`].
    pub fn push_typed(&self, entry: Queued, typed: Option<String>) {
        let entry = Entry::new(entry, typed);
        self.entries().push_back(entry);
    }

    /// The newest entry, for editing.
    pub fn take_last(&self) -> Option<Queued> {
        self.entries().pop_back().map(|entry| entry.item)
    }

    /// The messages in front of the first command, oldest first.
    pub fn take_messages(&self) -> Vec<Message> {
        let mut entries = self.entries();
        let mut out = Vec::new();
        while let Some(entry) = entries.pop_front() {
            match entry.item {
                Queued::Message(text) => out.push(Message {
                    text,
                    typed: entry.typed,
                }),
                Queued::Command(_) => {
                    entries.push_front(entry);
                    break;
                }
            }
        }
        out
    }

    /// What goes next once no turn runs: the messages up to the first command as one message, or
    /// the command in front. A message of the program's text for a command (`/agents run`) goes
    /// alone: joined, its typed line would name the other words too.
    pub fn take_next(&self) -> Option<Queued> {
        self.take_next_typed().map(|(entry, _)| entry)
    }

    /// [`Self::take_next`] with [`Message::typed`].
    pub fn take_next_typed(&self) -> Option<(Queued, Option<String>)> {
        let mut messages = self.take_messages();
        if messages.is_empty() {
            return self.entries().pop_front().map(|e| (e.item, e.typed));
        }
        let requests = messages.iter().position(|m| shown(&m.text) != m.text);
        let rest = messages.split_off(requests.map_or(messages.len(), |at| at.max(1)));
        self.put_back(rest);
        let told = messages.iter().any(|message| message.typed.is_some());
        let typed = told.then(|| typed_in(&messages));
        Some((Queued::Message(text_of(&messages)), typed))
    }

    /// The next turn starts at once with a message that waits in front.
    pub fn goes_on(&self) -> bool {
        self.entries()
            .front()
            .is_some_and(|e| matches!(e.item, Queued::Message(_)))
    }

    /// Messages that were taken but did not reach the model go back to the front.
    pub fn put_back(&self, messages: Vec<Message>) {
        let mut entries = self.entries();
        for Message { text, typed } in messages.into_iter().rev() {
            entries.push_front(Entry::new(Queued::Message(text), typed));
        }
    }

    /// Everything, oldest first; the queue is empty afterwards.
    pub fn take_all(&self) -> Vec<Queued> {
        self.entries().drain(..).map(|entry| entry.item).collect()
    }

    /// Total count and short prefixes of the newest entries, in display order.
    pub fn preview(&self, count: usize, max_chars: usize) -> (usize, Vec<String>) {
        let entries = self.entries();
        let len = entries.len();
        let shown = entries
            .range(len.saturating_sub(count)..)
            .map(|e| {
                e.item.text()[..e.shown_bytes]
                    .chars()
                    .take(max_chars)
                    .collect()
            })
            .collect();
        (len, shown)
    }

    /// A copy of the entries, oldest first.
    pub fn snapshot(&self) -> Vec<Queued> {
        let entries = self.entries();
        entries.iter().map(|entry| entry.item.clone()).collect()
    }
}

/// Between messages that go as one.
pub const BETWEEN: &str = "\n\n";

/// Several messages as one.
pub fn join(messages: &[String]) -> String {
    messages.join(BETWEEN)
}

/// The text of `messages` as one.
pub(crate) fn text_of(messages: &[Message]) -> String {
    let texts: Vec<&str> = messages.iter().map(|m| m.text.as_str()).collect();
    texts.join(BETWEEN)
}

/// The words the user typed in `messages`, taken of each by itself: in the joined ones the text the
/// program sends for a command hides what the user typed after it.
pub(crate) fn typed_in(messages: &[Message]) -> String {
    let typed = |m: &Message| m.typed.clone().unwrap_or_else(|| typed_words(&m.text));
    join(&messages.iter().map(typed).collect::<Vec<_>>())
}

/// Finds the messages from the queue among the events: the first [`Event::UserMessage`] of a turn
/// is the one that started it, the others came from the queue.
#[derive(Debug, Default)]
pub struct Deliveries {
    started: bool,
}

impl Deliveries {
    /// What the user typed of the message the model got from the queue with this event.
    pub fn track<'a>(&mut self, event: &'a Event) -> Option<&'a str> {
        match event {
            Event::TurnStarted => self.started = false,
            Event::UserMessage { text, .. } => {
                return std::mem::replace(&mut self.started, true).then(|| shown(text));
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> Queued {
        Queued::Message(text.to_owned())
    }

    #[test]
    fn preview_only_copies_the_requested_prefix_of_the_last_entries() {
        let queue = MessageQueue::default();
        let request = crate::prompts::request("/agents run a x", "Start one run_agent");
        let paste = "я".repeat(3000);
        for text in ["older", &request, &paste] {
            queue.push(message(text));
        }
        let (count, shown) = queue.preview(2, 16);
        assert_eq!(count, 3);
        assert_eq!(shown, ["/agents run a x".to_owned(), "я".repeat(16)]);
        assert_eq!(queue.take_last(), Some(message(&paste)));
    }

    #[test]
    fn messages_go_up_to_the_first_command() {
        let queue = MessageQueue::default();
        let command = Queued::Command("/status".to_owned());
        for entry in [message("a"), message("b"), command.clone(), message("c")] {
            queue.push(entry);
        }
        assert!(queue.goes_on());
        let taken = queue.take_messages();
        assert_eq!(text_of(&taken), "a\n\nb");
        assert_eq!(queue.take_messages(), [], "the command waits");
        assert!(!queue.goes_on());
        queue.put_back(taken);
        assert_eq!(queue.take_next(), Some(message("a\n\nb")));
        assert_eq!(queue.take_next(), Some(command));
        assert_eq!(queue.take_last(), Some(message("c")));
        assert_eq!(queue.take_next(), None);
    }

    /// The typed words of a message go with it, also back into the queue and into the joined one.
    #[test]
    fn the_typed_words_stay_with_their_message() {
        let queue = MessageQueue::default();
        queue.push(message("typed @s:a"));
        queue.push_typed(message("see @s:b"), Some("see ".to_owned()));
        let taken = queue.take_messages();
        assert_eq!(typed_in(&taken), "typed @s:a\n\nsee ");
        queue.put_back(taken);
        let next = queue.take_next_typed();
        let typed = Some("typed @s:a\n\nsee ".to_owned());
        assert_eq!(next, Some((message("typed @s:a\n\nsee @s:b"), typed)));
        queue.push(message("typed @s:a"));
        assert_eq!(queue.take_next_typed(), Some((message("typed @s:a"), None)));
    }

    #[test]
    fn a_request_of_a_command_goes_alone_and_shows_the_typed_line() {
        let request = crate::prompts::request("/agents run a x", "Start one run_agent");
        let queue = MessageQueue::default();
        for text in ["раз", &request, "два"] {
            queue.push(message(text));
        }
        assert_eq!(queue.snapshot()[1].shown(), "/agents run a x");
        assert_eq!(queue.take_next(), Some(message("раз")));
        assert_eq!(queue.take_next(), Some(message(&request)));
        assert_eq!(queue.take_next(), Some(message("два")));
    }

    #[test]
    fn only_the_later_messages_of_a_turn_are_deliveries() {
        let user = |text: &str| Event::user(text.into());
        let mut deliveries = Deliveries::default();
        for _ in 0..2 {
            assert_eq!(deliveries.track(&Event::TurnStarted), None);
            assert_eq!(deliveries.track(&user("question")), None);
            assert_eq!(deliveries.track(&user("remark")), Some("remark"));
        }
    }
}
