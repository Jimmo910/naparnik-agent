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

use super::events::{Pass, Reader, Record};
use crate::app::{ANSWER_DELAY, AppInput, PassContext};
use crate::input::{Editor as Field, History};
use crate::text;
pub use crate::text::REPL_PROMPT;

mod prompt;
mod screen;
pub use prompt::Prompt;
pub use screen::question;
#[cfg(test)]
mod tests;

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
    Suspend,
    End,
}

#[derive(Default)]
pub(super) struct Editor {
    text: Field,
    history: History,
    screen: screen::Screen,
    dirty: bool,
    escape: bool,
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
                self.paste(&value, pass.text_at);
                return Ok(None);
            }
            AppInput::Resize(width, height) => {
                self.screen.resize((width, height));
                self.dirty |= !self.text.is_empty();
                return Ok(None);
            }
            AppInput::Key(key, at) if key.kind == KeyEventKind::Press => (key, at),
            _ => return Ok(None),
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        if key.code == KeyCode::Enter {
            let together = self.text.pace.together(at) || pass.text_at.is_some();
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
            KeyCode::Char('c' | 'C') if ctrl => return self.interrupt(out),
            KeyCode::Char('z' | 'Z') if ctrl && cfg!(unix) => {
                self.finish(prompt, out)?;
                return Ok(Some(Input::Suspend));
            }
            KeyCode::Char(c) if ctrl && self.eof(c) => return Ok(Some(Input::End)),
            KeyCode::Delete if !self.text.at_end() => {
                self.text.delete_forward();
                self.after_delete(at);
            }
            KeyCode::Char('w' | 'W') if ctrl && self.text.cursor() > 0 => {
                self.text.delete_space_word_back();
                self.after_delete(at);
            }
            KeyCode::Char('u' | 'U') if ctrl => self.clear_visible(),
            KeyCode::Backspace | KeyCode::Delete if self.text.is_empty() => self.clear_visible(),
            KeyCode::Char('w' | 'W') if ctrl && self.text.is_empty() => self.clear_visible(),
            KeyCode::Backspace if self.text.cursor() > 0 => {
                let erased = prompt.is_empty()
                    && !self.dirty
                    && self.text.at_end()
                    && self.screen.erase_last(out, self.text.text())?;
                self.text.delete_back();
                self.after_delete(at);
                self.dirty = !erased || self.text.is_empty();
            }
            KeyCode::Esc if self.text.is_empty() => self.escape = true,
            KeyCode::Tab => self.insert('\t', at, prompt, out)?,
            KeyCode::Char(c) if !ctrl && !c.is_control() => self.insert(c, at, prompt, out)?,
            code => self.navigate(code, prompt),
        }
        Ok(None)
    }

    fn paste(&mut self, value: &str, at: Option<Instant>) {
        self.marked = true;
        self.hint = None;
        self.breaks = 0;
        self.text.pace.after_paste(at);
        self.text.insert(value);
        self.changed();
    }

    fn interrupt(&mut self, out: &mut impl Write) -> io::Result<Option<Input>> {
        self.screen.erase(out)?;
        self.clear();
        self.dirty = false;
        Ok(Some(Input::Interrupt))
    }

    fn eof(&self, c: char) -> bool {
        self.text.is_empty()
            && !self.escape
            && (matches!(c, 'd' | 'D') || cfg!(windows) && matches!(c, 'z' | 'Z'))
    }

    fn after_delete(&mut self, at: Instant) {
        if self.text.is_empty() {
            self.clear();
        } else {
            if !self.text.pace.continuing(at) {
                self.text.pace.break_run();
            }
            self.changed();
        }
    }

    fn navigate(&mut self, code: KeyCode, prompt: &str) {
        let cursor = self.text.cursor();
        match code {
            KeyCode::Left => self.text.move_left(),
            KeyCode::Right => self.text.move_right(),
            KeyCode::Home => self.text.move_line_start(),
            KeyCode::End => self.text.move_line_end(),
            KeyCode::Up | KeyCode::Down if prompt == REPL_PROMPT => {
                let recalled = if code == KeyCode::Up {
                    self.history.older(&self.text)
                } else {
                    self.history.newer()
                };
                let Some(field) = recalled else { return };
                self.dirty |= self.text.text() != field.text();
                self.text = field;
                self.marked = !self.text.is_empty();
                self.escape = false;
            }
            _ => return,
        }
        self.text.pace.break_run();
        self.dirty |= cursor != self.text.cursor();
    }

    fn changed(&mut self) {
        self.history.reset();
        self.escape = false;
        self.dirty = true;
    }

    fn clear(&mut self) {
        self.history.reset();
        *self = Self {
            history: std::mem::take(&mut self.history),
            screen: std::mem::take(&mut self.screen),
            dirty: true,
            ..Self::default()
        };
    }

    fn clear_visible(&mut self) {
        let redraw = self.dirty || !self.text.is_empty();
        self.clear();
        self.dirty = redraw;
    }

    /// Coalesce the keys of a single read into one redraw.
    fn render(&mut self, prompt: &str, out: &mut impl Write) -> io::Result<()> {
        if std::mem::take(&mut self.dirty) {
            self.screen.draw(out, prompt, &self.text)?;
        }
        Ok(())
    }

    fn finish(&mut self, prompt: &str, out: &mut impl Write) -> io::Result<()> {
        self.dirty |= !self.text.at_end();
        let cursor = self.text.cursor();
        self.text.move_to_end();
        self.render(prompt, out)?;
        self.text.set_cursor(cursor);
        self.screen.reset();
        writeln!(out, "\r")
    }

    fn insert(
        &mut self,
        c: char,
        at: Instant,
        prompt: &str,
        out: &mut impl Write,
    ) -> io::Result<()> {
        self.text.pace.insert(at, c == '\n');
        self.text.push(c);
        let append = !self.dirty && self.text.at_end();
        self.changed();
        if append {
            self.dirty = !self.screen.append(out, prompt, self.text.text(), c)?;
        }
        Ok(())
    }

    fn continue_lines(
        &mut self,
        at: Instant,
        prompt: &str,
        out: &mut impl Write,
    ) -> io::Result<()> {
        for _ in 0..std::mem::take(&mut self.breaks) {
            self.insert('\n', at, prompt, out)?;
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
        if together {
            self.hint = None;
            self.insert('\n', at, prompt, out)?;
            return Ok(None);
        }
        self.finish(prompt, out)?;
        let text = self.text.text();
        let command = text.trim_start().starts_with('/') || text.starts_with('!');
        if self.text.pace.needs_confirmation(text, command)
            && at.saturating_duration_since(*self.hint.get_or_insert(at)) < ANSWER_DELAY
        {
            self.breaks += usize::from(self.text.at_end());
            writeln!(out, "{}\r", text::PASTE_RETRY)?;
            self.dirty = true;
            self.render(prompt, out)?;
            return Ok(None);
        }
        if (prompt.is_empty() || prompt == REPL_PROMPT)
            && !text.trim().is_empty()
            && !crate::input::private(text)
            && naparnik_core::slash::files::dropped(text.trim()).is_none()
        {
            self.history.push(&self.text);
        }
        let submission = Submission {
            text: if self.escape { "\x1b" } else { text }.to_owned(),
            // A short answer or a code follows the same rules as a command.
            pasted: self.marked || self.text.pace.needs_confirmation(text, true),
        };
        self.clear();
        self.dirty = false;
        Ok(Some(Input::Submit(submission)))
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
        let guard = Self;
        Self::resume()?;
        Ok(guard)
    }

    pub fn resume() -> io::Result<()> {
        enable_raw_mode()?;
        if io::stdout().is_terminal() {
            paste_support(crossterm::execute!(io::stdout(), EnableBracketedPaste))?;
        }
        Ok(())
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

/// Keep the same read alive across the timeout. It may already hold part
/// of a pass, including an Enter waiting for the rest of a pasted line.
async fn next_pass(
    reader: &mut Reader,
    prompts: &Prompt,
    terminal: &mut impl Write,
) -> io::Result<Option<Pass>> {
    let mut read = std::pin::pin!(reader.next_line_pass());
    let deadline = prompts.lock()?.hint_deadline();
    if let Some(due) = deadline {
        tokio::select! {
            biased;
            pass = &mut read => return Ok(pass),
            () = tokio::time::sleep_until(due.into()) => prompts.lock()?.hint_if_due(super::now(), terminal)?,
        }
    }
    Ok(read.await)
}

pub async fn read(
    lines: &UnboundedSender<io::Result<Submission>>,
    interrupts: &UnboundedSender<()>,
    prompts: &Prompt,
    suspend: fn() -> io::Result<()>,
) -> io::Result<()> {
    let mut reader = Reader::new();
    let mut terminal = echo();
    while let Some(mut pass) = next_pass(&mut reader, prompts, &mut terminal).await? {
        let mut state = prompts.lock()?;
        while let Some(input) = pass.next_input(&mut None)? {
            match state.handle(input, pass.context, pass.at, &mut terminal)? {
                Some(Input::End) => return Ok(()),
                Some(Input::Interrupt) => _ = interrupts.send(()),
                Some(Input::Suspend) => {
                    terminal.flush()?;
                    suspend()?;
                    state.field.screen.refresh_size();
                    state.field.dirty = true;
                }
                Some(Input::Submit(line)) => {
                    if lines.send(Ok(line)).is_err() {
                        return Ok(());
                    }
                }
                None => {}
            }
        }
        state.render(&mut terminal)?;
        terminal.flush()?;
        if state.field.hint == Some(pass.at) {
            state.field.hint = Some(super::now());
        }
    }
    Ok(())
}
