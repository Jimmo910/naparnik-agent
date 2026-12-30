//! `/rewind` in the line dialogue: a numbered list of messages, a numbered list of what goes
//! back, and separate questions about conflicts and other projects. An empty answer cancels.

use naparnik_core::display::sanitize;
use naparnik_core::protocol::Event;
use naparnik_core::rewind::Offer;

use super::{Read, Repl, parse_yes_no};
use crate::history::pick;
use crate::{rewind, text};

impl Repl {
    pub(super) async fn rewind(&mut self) -> anyhow::Result<()> {
        // Typed behind the command, for the place the user leaves; not sent after a cancel either.
        self.term.lines.print_not_sent(&self.session.handle.queue)?;
        let points = match rewind::list(self.session.journal_path.as_deref()).await {
            Ok(points) => points,
            Err(e) => {
                self.term.lines.error(sanitize(&e))?;
                return Ok(());
            }
        };
        if points.is_empty() {
            self.term.lines.say(text::REWIND_NONE)?;
            return Ok(());
        }
        let labels: Vec<String> = points.iter().map(rewind::label).collect();
        let Some(index) = self.pick_line(text::REWIND_TITLE, &labels).await? else {
            return Ok(());
        };
        let message = points[index].message;
        let journal = self.session.journal_path.as_deref();
        match rewind::offer(journal, message, &self.ctx.config.project_root).await {
            Ok(offer) => self.rewind_to(&offer).await,
            Err(e) => {
                self.term.lines.error(sanitize(&e))?;
                Ok(())
            }
        }
    }

    async fn rewind_to(&mut self, offer: &Offer) -> anyhow::Result<()> {
        self.print_lines(&offer.notes())?;
        let choices = offer.choices();
        let labels: Vec<String> = choices.iter().map(|c| c.label().to_owned()).collect();
        let Some(index) = self.pick_line(text::REWIND_WHAT, &labels).await? else {
            return Ok(());
        };
        let choice = choices[index];
        let (mut overwrite, mut outside) = (false, false);
        if offer.asks(choice) {
            let Some(yes) = self.confirm_files(&offer.conflict_lines()).await? else {
                return Ok(());
            };
            overwrite = yes;
            let Some(yes) = self.confirm_files(&offer.outside_lines(overwrite)).await? else {
                return Ok(());
            };
            outside = yes;
        }
        self.send(offer.request(choice, overwrite, outside))?;
        let reply = self.wait(|event| choice.is_reply(event)).await?;
        if matches!(reply, Event::Notice { .. }) && choice.conversation() {
            // The user takes over: the goal would go on at once from the place gone back to.
            self.stop_goal()?;
            super::signals::clear_context(&mut self.status);
            self.usage = None;
            self.conversation = offer.point.place.conversation();
        }
        Ok(())
    }

    async fn confirm_files(&mut self, lines: &[String]) -> std::io::Result<Option<bool>> {
        if lines.is_empty() {
            return Ok(Some(false));
        }
        self.print_lines(lines)?;
        let Some(answer) = self.rewind_answer(text::REWIND_OVERWRITE).await? else {
            return Ok(None);
        };
        let yes = parse_yes_no(&answer);
        if yes.is_none() {
            self.term.lines.say(text::REWIND_CANCELLED)?;
        }
        Ok(yes)
    }

    /// Shows a numbered list and asks for a number; `None`: cancelled.
    async fn pick_line(&mut self, title: &str, rows: &[String]) -> std::io::Result<Option<usize>> {
        self.term.lines.say(title)?;
        for (n, row) in rows.iter().enumerate() {
            self.term
                .lines
                .say(&format!("{:>3}  {}", n + 1, sanitize(row)))?;
        }
        let Some(answer) = self.rewind_answer(text::REWIND_NUMBER).await? else {
            return Ok(None);
        };
        let index = pick(&answer, rows.len());
        if index.is_none() {
            self.term.lines.say(text::REWIND_CANCELLED)?;
        }
        Ok(index)
    }

    /// The answer to `prompt`; `None`: cancelled by an empty line, Ctrl+C or the end of input.
    async fn rewind_answer(&mut self, prompt: &str) -> std::io::Result<Option<String>> {
        Ok(match self.term.ask(prompt).await? {
            Read::Line(line) if !line.trim().is_empty() => Some(line),
            Read::Line(_) => None,
            Read::Eof => {
                self.eof = true;
                None
            }
            Read::Interrupted | Read::Due => {
                self.term.lines.say("")?;
                None
            }
        })
    }

    fn print_lines(&self, lines: &[String]) -> std::io::Result<()> {
        for line in lines {
            self.term.lines.say(&sanitize(line))?;
        }
        Ok(())
    }
}
