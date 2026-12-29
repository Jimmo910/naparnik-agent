//! One lock covers either a batch of echoed keys or a terminal write and
//! its redraw. Waiting for the next key never holds it.

use std::io::{self, IsTerminal as _, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use crossterm::event::{KeyCode, KeyModifiers};
use naparnik_core::config::{EnvSource as _, SystemEnv};

use super::{ANSWER_DELAY, AppInput, Editor, Input, PassContext, echo, text};

#[cfg(test)]
mod tests;

#[derive(Clone, Default)]
pub struct Prompt(Arc<Mutex<State>>);

impl Prompt {
    pub fn terminal() -> Self {
        let mut state = State::default();
        state.field.screen.dumb = SystemEnv.var("TERM").as_deref() == Some("dumb");
        state.field.screen.refresh_size();
        Self(Arc::new(Mutex::new(state)))
    }

    pub(super) fn lock(&self) -> io::Result<MutexGuard<'_, State>> {
        self.0.lock().map_err(|_| io::ErrorKind::Other.into())
    }

    pub fn write_output(&self, out: &mut impl Write, buf: &[u8]) -> io::Result<usize> {
        self.lock()?.write_output(out, buf)
    }

    pub fn show(&self, label: &str, question: bool) -> io::Result<()> {
        let mut state = self.lock()?;
        let mut out = io::stdout();
        if out.is_terminal() {
            return state.show(&mut out, label, question);
        }
        out.write_all(label.as_bytes())?;
        out.flush()?;
        state.show(&mut echo(), "", question)
    }

    pub fn dismiss(&self) -> io::Result<()> {
        self.lock()?.dismiss(&mut echo())
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) field: Editor,
    label: String,
    saved: Option<Saved>,
}

struct Saved {
    draft: Editor,
    shown: Instant,
    quiet_since: Instant,
    pending: bool,
}

impl Saved {
    fn new(draft: Editor) -> Self {
        let shown = super::super::now();
        Self {
            draft,
            shown,
            quiet_since: shown,
            pending: false,
        }
    }

    /// Keep a run of text with its editor, including separators read with it.
    fn continues(&mut self, at: Instant, pass: PassContext, input: &AppInput) -> bool {
        let text = match input {
            AppInput::Paste(_) => true,
            AppInput::Key(key, _) => match key.code {
                KeyCode::Char(_) => {
                    !key.modifiers.contains(KeyModifiers::CONTROL)
                        || key.modifiers.contains(KeyModifiers::ALT)
                }
                KeyCode::Tab => true,
                KeyCode::Enter => pass.text_at.is_some(),
                _ => false,
            },
            _ => false,
        };
        if text {
            self.pending = at.saturating_duration_since(self.quiet_since) < ANSWER_DELAY;
            if self.pending {
                self.quiet_since = self.quiet_since.max(at);
            }
        }
        at <= self.shown || (text && self.pending)
    }
}

impl State {
    #[cfg(test)]
    pub(super) fn with_editor(field: Editor) -> Self {
        Self {
            field,
            ..Self::default()
        }
    }

    pub(super) fn handle(
        &mut self,
        input: AppInput,
        pass: PassContext,
        at: Instant,
        out: &mut impl Write,
    ) -> io::Result<Option<Input>> {
        if let Some(saved) = &mut self.saved {
            let enter = pass.text_at.is_none()
                && matches!(&input, AppInput::Key(k, _) if k.code == KeyCode::Enter);
            if saved.continues(at, pass, &input) {
                if enter {
                    return Ok(None);
                }
                return saved.draft.handle(input, pass, "", &mut io::sink());
            }
            if enter && saved.pending {
                if saved.draft.text.pace.together(at) {
                    saved.quiet_since = at;
                    return saved.draft.handle(input, pass, "", &mut io::sink());
                }
                saved.pending = false;
                self.write_output(out, text::DRAFT_CONTINUED.as_bytes())?;
                return Ok(None);
            }
        }
        self.field.handle(input, pass, &self.label, out)
    }

    pub(super) fn render(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.field.render(&self.label, out)
    }

    pub(super) fn write_output(&mut self, out: &mut impl Write, buf: &[u8]) -> io::Result<usize> {
        if self.field.screen.output(out, buf)? {
            self.field.screen.draw(out, &self.label, &self.field.text)?;
        }
        out.flush()?;
        Ok(buf.len())
    }

    pub(super) fn show(
        &mut self,
        out: &mut impl Write,
        label: &str,
        question: bool,
    ) -> io::Result<()> {
        self.field.screen.erase(out)?;
        let draft = question.then(|| {
            let mut saved = std::mem::take(&mut self.field);
            std::mem::swap(&mut self.field.screen, &mut saved.screen);
            saved
        });
        label.clone_into(&mut self.label);
        out.write_all(label.as_bytes())?;
        self.field.screen.prompt(label);
        self.redraw(out)?;
        self.saved = draft.map(Saved::new);
        Ok(())
    }

    pub(super) fn dismiss(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.field.screen.erase(out)?;
        self.label.clear();
        if let Some(Saved { mut draft, .. }) = self.saved.take() {
            std::mem::swap(&mut self.field.screen, &mut draft.screen);
            draft.dirty = false;
            self.field = draft;
        }
        self.redraw(out)
    }

    fn redraw(&mut self, out: &mut impl Write) -> io::Result<()> {
        if !self.field.text.is_empty() {
            self.field.screen.draw(out, &self.label, &self.field.text)?;
        }
        out.flush()
    }
}
