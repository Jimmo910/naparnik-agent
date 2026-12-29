//! One lock covers either a batch of echoed keys or a terminal write and
//! its redraw. Waiting for the next key never holds it.

use std::io::{self, IsTerminal as _, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use naparnik_core::config::{EnvSource as _, SystemEnv};

use super::{Editor, echo};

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
    saved: Option<(Instant, Editor)>,
}

impl State {
    #[cfg(test)]
    pub(super) fn with_editor(field: Editor) -> Self {
        Self {
            field,
            ..Self::default()
        }
    }

    /// A read can already be in flight while the prompt is being printed.
    pub(super) fn input(&mut self, at: Instant) -> (&mut Editor, &str, bool) {
        if let Some((shown, draft)) = &mut self.saved
            && at <= *shown
        {
            return (draft, "", true);
        }
        (&mut self.field, &self.label, false)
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
        self.saved = draft.map(|draft| (super::super::now(), draft));
        Ok(())
    }

    pub(super) fn dismiss(&mut self, out: &mut impl Write) -> io::Result<()> {
        self.field.screen.erase(out)?;
        self.label.clear();
        if let Some((_, mut draft)) = self.saved.take() {
            std::mem::swap(&mut self.field.screen, &mut draft.screen);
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
