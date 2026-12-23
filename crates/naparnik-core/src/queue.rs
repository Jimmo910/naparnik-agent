//! What the user types while a turn runs. The front end puts it into the [`MessageQueue`] of
//! [`crate::engine::EngineHandle`]; the engine takes the messages at the front after the running
//! tool calls (`engine::steer`), and whatever is left when the turn ends is the front end's again.
//! One shared queue, not ops: a message taken back for editing cannot be on its way to the model.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::prompts::shown;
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

/// The queue of one session; clones share it.
#[derive(Debug, Clone, Default)]
pub struct MessageQueue(Arc<Mutex<VecDeque<Queued>>>);

impl MessageQueue {
    fn entries(&self) -> MutexGuard<'_, VecDeque<Queued>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn push(&self, entry: Queued) {
        self.entries().push_back(entry);
    }

    /// The newest entry, for editing.
    pub fn take_last(&self) -> Option<Queued> {
        self.entries().pop_back()
    }

    /// The messages in front of the first command, oldest first.
    pub fn take_messages(&self) -> Vec<String> {
        let mut entries = self.entries();
        let mut out = Vec::new();
        while let Some(entry) = entries.pop_front() {
            match entry {
                Queued::Message(text) => out.push(text),
                command @ Queued::Command(_) => {
                    entries.push_front(command);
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
        let mut messages = self.take_messages();
        if messages.is_empty() {
            return self.entries().pop_front();
        }
        let requests = messages.iter().position(|text| shown(text) != text);
        let rest = messages.split_off(requests.map_or(messages.len(), |at| at.max(1)));
        self.put_back(rest);
        Some(Queued::Message(join(&messages)))
    }

    /// The next turn starts at once with a message that waits in front.
    pub fn goes_on(&self) -> bool {
        matches!(self.entries().front(), Some(Queued::Message(_)))
    }

    /// Messages that were taken but did not reach the model go back to the front.
    pub fn put_back(&self, messages: Vec<String>) {
        let mut entries = self.entries();
        for text in messages.into_iter().rev() {
            entries.push_front(Queued::Message(text));
        }
    }

    /// Everything, oldest first; the queue is empty afterwards.
    pub fn take_all(&self) -> Vec<Queued> {
        self.entries().drain(..).collect()
    }

    /// A copy of the entries, oldest first.
    pub fn snapshot(&self) -> Vec<Queued> {
        self.entries().iter().cloned().collect()
    }
}

/// Several messages as one.
pub fn join(messages: &[String]) -> String {
    messages.join("\n\n")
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
            Event::UserMessage { text } => {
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
    fn messages_go_up_to_the_first_command() {
        let queue = MessageQueue::default();
        let command = Queued::Command("/status".to_owned());
        for entry in [message("a"), message("b"), command.clone(), message("c")] {
            queue.push(entry);
        }
        assert!(queue.goes_on());
        assert_eq!(queue.take_messages(), ["a", "b"]);
        assert_eq!(queue.take_messages(), [""; 0], "the command waits");
        assert!(!queue.goes_on());
        queue.put_back(vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(queue.take_next(), Some(message("a\n\nb")));
        assert_eq!(queue.take_next(), Some(command));
        assert_eq!(queue.take_last(), Some(message("c")));
        assert_eq!(queue.take_next(), None);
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
        let user = |text: &str| Event::UserMessage { text: text.into() };
        let mut deliveries = Deliveries::default();
        for _ in 0..2 {
            assert_eq!(deliveries.track(&Event::TurnStarted), None);
            assert_eq!(deliveries.track(&user("question")), None);
            assert_eq!(deliveries.track(&user("remark")), Some("remark"));
        }
    }
}
