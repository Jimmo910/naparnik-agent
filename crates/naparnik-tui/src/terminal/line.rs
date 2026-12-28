//! Interactive input for the line dialogue. A canonical terminal hands over a whole
//! line at once, losing the distinction between typed keys and a pasted command.
//! Use the same passes as the full-screen interface, without drawing a viewport.

use std::io::{self, IsTerminal as _, Write};
use std::time::Instant;

use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, KeyCode, KeyEventKind, KeyModifiers,
};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use tokio::sync::mpsc::UnboundedSender;

use super::events::Reader;
use crate::app::{ANSWER_DELAY, AppInput, FAST_CHAR_GAP, PassContext};
use crate::text;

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
    last: Option<Instant>,
    pasted: bool,
    hint: Option<Instant>,
}

impl Editor {
    pub(super) fn handle(
        &mut self,
        input: AppInput,
        pass: PassContext,
        out: &mut impl Write,
    ) -> io::Result<Option<Input>> {
        let (key, at) = match input {
            AppInput::Paste(value) => {
                self.pasted = true;
                self.hint = None;
                self.last = pass.text_at;
                let clean = crate::input::clean(&value);
                self.text.push_str(&clean);
                write!(out, "{clean}")?;
                return Ok(None);
            }
            AppInput::Key(key, at) if key.kind == KeyEventKind::Press => (key, at),
            _ => return Ok(None),
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL)
            && !key.modifiers.contains(KeyModifiers::ALT);
        let fast = self
            .last
            .is_some_and(|last| at.saturating_duration_since(last) <= FAST_CHAR_GAP);
        if key.code == KeyCode::Enter || (ctrl && key.code == KeyCode::Char('j')) {
            return self.enter(at, fast || pass.text_at.is_some(), out);
        }
        self.hint = None;
        match key.code {
            KeyCode::Char('c' | 'C') if ctrl => {
                *self = Self::default();
                return Ok(Some(Input::Interrupt));
            }
            KeyCode::Char('d' | 'D') if ctrl => return Ok(Some(Input::End)),
            KeyCode::Char('z' | 'Z') if ctrl && cfg!(windows) => return Ok(Some(Input::End)),
            KeyCode::Char('u' | 'U') if ctrl => {
                *self = Self::default();
                writeln!(out)?;
            }
            KeyCode::Backspace => {
                if self.text.pop().is_some() {
                    write!(out, "\x08 \x08")?;
                }
                if self.text.is_empty() {
                    *self = Self::default();
                }
            }
            KeyCode::Esc if self.text.is_empty() => self.text.push('\x1b'),
            KeyCode::Tab => self.insert('\t', at, fast, out)?,
            KeyCode::Char(c) if !ctrl && !c.is_control() => self.insert(c, at, fast, out)?,
            _ => {}
        }
        Ok(None)
    }

    fn insert(&mut self, c: char, at: Instant, fast: bool, out: &mut impl Write) -> io::Result<()> {
        self.last = Some(at);
        self.pasted |= fast;
        self.text.push(c);
        write!(out, "{c}")
    }

    fn enter(
        &mut self,
        at: Instant,
        together: bool,
        out: &mut impl Write,
    ) -> io::Result<Option<Input>> {
        writeln!(out)?;
        if together {
            self.pasted = true;
            self.last = Some(at);
            self.hint = None;
            self.text.push('\n');
            return Ok(None);
        }
        let command = self.text.trim_start().starts_with('/') || self.text.starts_with('!');
        if self.pasted && command && self.text.trim_end().contains('\n') {
            writeln!(out, "{}", text::COMMAND_LINE)?;
            return Ok(None);
        }
        if self.pasted
            && self
                .hint
                .is_none_or(|t| at.saturating_duration_since(t) < ANSWER_DELAY)
        {
            self.hint = Some(at);
            writeln!(out, "{}", text::PASTE_RETRY)?;
            return Ok(None);
        }
        let field = std::mem::take(self);
        Ok(Some(Input::Submit(Submission {
            text: field.text,
            pasted: field.pasted,
        })))
    }
}

/// The caller owns this guard for as long as the dialogue runs.
pub struct Mode;

impl Mode {
    pub fn start() -> io::Result<Self> {
        enable_raw_mode()?;
        let guard = Self;
        if io::stdout().is_terminal() {
            crossterm::execute!(io::stdout(), EnableBracketedPaste)?;
        }
        Ok(guard)
    }

    /// Also used on a termination path which does not run destructors.
    pub fn restore() {
        let _ = disable_raw_mode();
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
) -> io::Result<()> {
    let mut reader = Reader::new();
    let mut field = Editor::default();
    let mut out = echo();
    while let Some(mut pass) = reader.next_pass().await {
        reader.prepare_pass(&mut pass, true).await;
        while let Some(input) = pass.next_input(&mut None)? {
            match field.handle(input, pass.context, &mut out)? {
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
