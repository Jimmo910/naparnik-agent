//! Interactive input for the line dialogue. A canonical terminal hands over a whole
//! line at once, losing the distinction between typed keys and a pasted command.
//! Use the same passes as the full-screen interface, without drawing a viewport.

use std::io::{self, IsTerminal as _, Write};
use std::time::Instant;

use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use tokio::sync::mpsc::UnboundedSender;

use super::events::{Reader, Record};
use crate::app::{ANSWER_DELAY, AppInput, PassContext};
use crate::input::Pace;
use crate::text;

/// Raw terminals report LF as Ctrl+J. Classify it as Enter in the line dialogue.
pub(super) fn line_ending(mut record: Record) -> Record {
    if let Record::Event(Ok(Event::Key(key))) = &mut record
        && key.modifiers == KeyModifiers::CONTROL
        && matches!(key.code, KeyCode::Char('j' | 'J'))
    {
        key.code = KeyCode::Enter;
        key.modifiers = KeyModifiers::NONE;
    }
    record
}

/// Keep the origin until the consumer knows whether this line would answer a question.
#[derive(Debug)]
pub struct Submission {
    pub text: String,
    pub pasted: bool,
}

impl From<&str> for Submission {
    fn from(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            pasted: false,
        }
    }
}

pub(super) enum Input {
    Submit(Submission),
    Interrupt,
    End,
}

#[derive(Default)]
pub(super) struct Editor {
    text: String,
    pace: Pace,
    marked: bool,
    hint: Option<Instant>,
    breaks: usize,
}

impl Editor {
    pub(super) fn handle(
        &mut self,
        input: AppInput,
        pass: PassContext,
        prompt: &str,
        out: &mut impl Write,
    ) -> io::Result<Option<Input>> {
        let (key, at) = match input {
            AppInput::Paste(value) => {
                self.marked = true;
                self.hint = None;
                self.breaks = 0;
                self.pace.after_paste(pass.text_at);
                let clean = crate::input::clean(&value);
                self.text.push_str(&clean);
                write!(out, "{}", clean.replace('\n', "\r\n"))?;
                return Ok(None);
            }
            AppInput::Key(key, at) if key.kind == KeyEventKind::Press => (key, at),
            _ => return Ok(None),
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        if key.code == KeyCode::Enter {
            let together = self.pace.together(at) || pass.text_at.is_some();
            if together {
                self.continue_lines(at, prompt, out)?;
            }
            return self.enter(at, together, prompt, out);
        }
        self.hint = None;
        if key.code == KeyCode::Tab
            || matches!(key.code, KeyCode::Char(c) if !ctrl && !c.is_control())
        {
            self.continue_lines(at, prompt, out)?;
        } else {
            self.breaks = 0;
        }
        match key.code {
            KeyCode::Char('c' | 'C') if ctrl => {
                *self = Self::default();
                return Ok(Some(Input::Interrupt));
            }
            KeyCode::Char('d' | 'D') if ctrl && self.text.is_empty() => {
                return Ok(Some(Input::End));
            }
            KeyCode::Char('z' | 'Z') if ctrl && cfg!(windows) && self.text.is_empty() => {
                return Ok(Some(Input::End));
            }
            KeyCode::Char('u' | 'U') if ctrl => {
                *self = Self::default();
                writeln!(out, "\r")?;
            }
            KeyCode::Backspace => {
                if !self.pace.continuing(at) {
                    self.pace.break_run();
                }
                if self.text.pop().is_some() {
                    self.pace.clear_tail();
                    write!(out, "\x08 \x08")?;
                }
                if self.text.is_empty() {
                    *self = Self::default();
                }
            }
            KeyCode::Esc if self.text.is_empty() => self.text.push('\x1b'),
            KeyCode::Tab => self.insert('\t', at, out)?,
            KeyCode::Char(c) if !ctrl && !c.is_control() => self.insert(c, at, out)?,
            _ => {}
        }
        Ok(None)
    }

    fn insert(&mut self, c: char, at: Instant, out: &mut impl Write) -> io::Result<()> {
        self.pace.insert(at, false);
        self.text.push(c);
        write!(out, "{c}")
    }

    fn continue_lines(
        &mut self,
        at: Instant,
        prompt: &str,
        out: &mut impl Write,
    ) -> io::Result<()> {
        for _ in 0..std::mem::take(&mut self.breaks) {
            self.enter(at, true, prompt, out)?;
        }
        Ok(())
    }

    fn enter(
        &mut self,
        at: Instant,
        together: bool,
        prompt: &str,
        out: &mut impl Write,
    ) -> io::Result<Option<Input>> {
        writeln!(out, "\r")?;
        if together {
            self.pace.insert(at, true);
            self.hint = None;
            self.text.push('\n');
            return Ok(None);
        }
        let command = self.text.trim_start().starts_with('/') || self.text.starts_with('!');
        if self.pace.needs_confirmation(&self.text, command)
            && at.saturating_duration_since(*self.hint.get_or_insert(at)) < ANSWER_DELAY
        {
            self.breaks += 1;
            writeln!(out, "{}\r", text::PASTE_RETRY)?;
            write!(out, "{prompt}{}", self.text.replace('\n', "\r\n"))?;
            return Ok(None);
        }
        let field = std::mem::take(self);
        Ok(Some(Input::Submit(Submission {
            // A short answer or a code follows the same rules as a command.
            pasted: field.marked || field.pace.needs_confirmation(&field.text, true),
            text: field.text,
        })))
    }
}

fn paste_support(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(()),
        other => other,
    }
}

/// Owned by the reader until it finishes or is cancelled.
pub struct Mode;

impl Mode {
    pub fn start() -> io::Result<Self> {
        enable_raw_mode()?;
        let guard = Self;
        if io::stdout().is_terminal() {
            paste_support(crossterm::execute!(io::stdout(), EnableBracketedPaste))?;
        }
        Ok(guard)
    }

    /// Restore keyboard input without waiting for the output stream.
    pub fn restore_input() {
        let _ = disable_raw_mode();
    }

    /// Also used on a termination path which does not run destructors.
    pub fn restore() {
        Self::restore_input();
        if io::stdout().is_terminal() {
            let _ = crossterm::execute!(io::stdout(), DisableBracketedPaste);
        }
    }
}

impl Drop for Mode {
    fn drop(&mut self) {
        Self::restore();
    }
}

/// Echo only to a terminal, never into redirected output.
fn echo() -> Box<dyn Write + Send> {
    if io::stderr().is_terminal() {
        Box::new(io::stderr())
    } else if io::stdout().is_terminal() {
        Box::new(io::stdout())
    } else {
        Box::new(io::sink())
    }
}

pub async fn read(
    lines: &UnboundedSender<io::Result<Submission>>,
    interrupts: &UnboundedSender<()>,
    mut prompts: tokio::sync::watch::Receiver<String>,
) -> io::Result<()> {
    let mut reader = Reader::new();
    let mut field = Editor::default();
    let mut out = echo();
    let mut prompt = prompts.borrow_and_update().clone();
    while let Some(mut pass) = reader.next_line_pass().await {
        if prompts.has_changed().unwrap_or(false) {
            prompt.clone_from(&prompts.borrow_and_update());
        }
        while let Some(input) = pass.next_input(&mut None)? {
            match field.handle(input, pass.context, &prompt, &mut out)? {
                Some(Input::End) => return Ok(()),
                Some(Input::Interrupt) => _ = interrupts.send(()),
                Some(Input::Submit(line)) => {
                    if lines.send(Ok(line)).is_err() {
                        return Ok(());
                    }
                }
                None => {}
            }
        }
        out.flush()?;
        if field.hint == Some(pass.at) {
            field.hint = Some(super::now());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_markers_are_optional_on_a_legacy_console() {
        assert!(paste_support(Err(io::ErrorKind::Unsupported.into())).is_ok());
        assert!(paste_support(Err(io::ErrorKind::BrokenPipe.into())).is_err());
    }
}
