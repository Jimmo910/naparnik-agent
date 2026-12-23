//! `/rewind` in the line dialogue: a numbered list of messages, a numbered list of what goes
//! back, and one question about files something else has changed. An empty answer cancels.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::Event;
use naparnik_core::rewind::Offer;

use super::{Read, Repl, parse_yes_no, typed};
use crate::history::pick;
use crate::{rewind, text};

impl Repl {
    pub(super) async fn rewind(&mut self) -> anyhow::Result<()> {
        // Typed behind the command, for the place the user leaves; not sent after a cancel either.
        typed::print_not_sent(&self.session.handle.queue);
        let points = match rewind::list(self.session.journal_path.as_deref()).await {
            Ok(points) => points,
            Err(e) => {
                failed(&e);
                return Ok(());
            }
        };
        if points.is_empty() {
            println!("{}", text::REWIND_NONE);
            return Ok(());
        }
        let labels: Vec<String> = points.iter().map(rewind::label).collect();
        let Some(index) = self.pick_line(text::REWIND_TITLE, &labels).await else {
            return Ok(());
        };
        let message = points[index].message;
        match rewind::offer(self.session.journal_path.as_deref(), message).await {
            Ok(offer) => self.rewind_to(&offer).await,
            Err(e) => {
                failed(&e);
                Ok(())
            }
        }
    }

    async fn rewind_to(&mut self, offer: &Offer) -> anyhow::Result<()> {
        print_lines(&offer.notes());
        let choices = offer.choices();
        let labels: Vec<String> = choices.iter().map(|c| c.label().to_owned()).collect();
        let Some(index) = self.pick_line(text::REWIND_WHAT, &labels).await else {
            return Ok(());
        };
        let choice = choices[index];
        let mut overwrite = false;
        if offer.asks(choice) {
            print_lines(&offer.conflict_lines());
            let Some(answer) = self.rewind_answer(text::REWIND_OVERWRITE).await else {
                return Ok(());
            };
            let Some(yes) = parse_yes_no(&answer) else {
                println!("{}", text::REWIND_CANCELLED);
                return Ok(());
            };
            overwrite = yes;
        }
        self.send(offer.request(choice, overwrite))?;
        self.wait(|e| matches!(e, Event::Notice { .. })).await?;
        if choice.conversation() {
            // The user takes over: the goal would go on at once from the place gone back to.
            self.stop_goal();
            self.status = None;
            self.usage = None;
            self.conversation = offer.point.place.conversation();
        }
        Ok(())
    }

    /// Shows a numbered list and asks for a number; `None`: cancelled.
    async fn pick_line(&mut self, title: &str, rows: &[String]) -> Option<usize> {
        println!("{title}");
        for (n, row) in rows.iter().enumerate() {
            println!("{:>3}  {}", n + 1, sanitize(row));
        }
        let answer = self.rewind_answer(text::REWIND_NUMBER).await?;
        let index = pick(&answer, rows.len());
        if index.is_none() {
            println!("{}", text::REWIND_CANCELLED);
        }
        index
    }

    /// The answer to `prompt`; `None`: cancelled by an empty line, Ctrl+C or the end of input.
    async fn rewind_answer(&mut self, prompt: &str) -> Option<String> {
        match self.term.ask(prompt).await {
            Read::Line(line) if !line.trim().is_empty() => Some(line),
            Read::Line(_) => None,
            Read::Eof => {
                self.eof = true;
                None
            }
            Read::Interrupted | Read::Due => {
                println!();
                None
            }
        }
    }
}

fn print_lines(lines: &[String]) {
    for line in lines {
        println!("{}", sanitize(line));
    }
}

fn failed(why: &str) {
    eprintln!("{}: {}", text::ERROR, sanitize(why));
}
