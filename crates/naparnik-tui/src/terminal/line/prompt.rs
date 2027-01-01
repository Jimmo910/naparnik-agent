//! One lock covers either a batch of echoed keys or a terminal write and
//! its redraw. Waiting for the next key never holds it.

use std::io::{self, IsTerminal as _, Write};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEventKind, KeyModifiers};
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

    /// Reports a newly set-aside draft from a paste or a burst of keys.
    pub fn show(&self, label: &str, question: bool) -> io::Result<bool> {
        let mut state = self.lock()?;
        let mut out = io::stdout();
        if out.is_terminal() {
            return state.show(&mut out, label, question);
        }
        out.write_all(label.as_bytes())?;
        out.flush()?;
        state.show(&mut echo(), "", question)
    }

    /// Whether the consumer should treat the line as following other text.
    pub fn dismiss(&self) -> io::Result<bool> {
        let mut state = self.lock()?;
        state.include_refused();
        state.dismiss(&mut echo())
    }

    /// Keep refused input beside the draft. Filling an idle draft before
    /// showing the question again would change the answer delay.
    pub fn dismiss_refused(&self, text: &str) -> io::Result<()> {
        let mut state = self.lock()?;
        state.refused.push_str(text);
        state.dismiss(&mut echo())?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) field: Editor,
    label: String,
    saved: Option<Saved>,
    refused: String,
    last_key: Option<Instant>,
}

// A word, a correction or the next part of a paste can follow a short pause.
// Wait for a longer pause both after showing a question over a draft and
// after each key of the draft. An idle, empty prompt keeps ANSWER_DELAY.
const DRAFT_QUIET: Duration = Duration::from_millis(1500);

/// The field that editing and cursor keys act on while a question is shown.
#[derive(PartialEq)]
enum Edits {
    Draft,
    /// The pause has passed since the last text of the draft.
    Answer,
    /// Esc has interrupted the question. Keep typing with the draft until dismissal.
    Cancelled,
}

struct Saved {
    draft: Editor,
    shown: Instant,
    ready: Instant,
    // Carried to Terminal::reply on dismissal, even after an isolated Enter.
    after_text: bool,
    // An isolated Enter still belongs to the last run of draft edits.
    pending: bool,
    hint_due: bool,
    edits: Edits,
}

fn editor_key(input: &AppInput) -> bool {
    matches!(
        input,
        AppInput::Key(..) | AppInput::Paste(_) | AppInput::LostKey(_)
    )
}

fn control(input: &AppInput) -> Option<char> {
    if let AppInput::Key(key, _) = input
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && let KeyCode::Char(c) = key.code
    {
        return Some(c.to_ascii_lowercase());
    }
    None
}

/// Any key that inserts no character. Enter counts as one.
fn command_key(input: &AppInput) -> bool {
    matches!(input, AppInput::Key(k, _) if !matches!(k.code, KeyCode::Char(_) | KeyCode::Tab))
        || control(input).is_some()
}

impl Editor {
    fn include_refused(&mut self, refused: &mut String) {
        if !refused.is_empty() {
            self.paste(&std::mem::take(refused), None);
            self.text.pace.require_confirmation();
        }
    }
}

impl Saved {
    fn new(draft: Editor, last_key: Option<Instant>) -> Self {
        let shown = super::super::now();
        let recent = last_key.is_some_and(|at| shown.saturating_duration_since(at) < DRAFT_QUIET);
        let delay = if recent || !draft.text.is_empty() {
            DRAFT_QUIET
        } else {
            ANSWER_DELAY
        };
        Self {
            after_text: recent,
            draft,
            shown,
            ready: shown + delay,
            pending: false,
            hint_due: false,
            edits: Edits::Draft,
        }
    }

    fn guarding_draft(&self) -> bool {
        self.after_text || !self.draft.text.is_empty()
    }

    fn restart(&mut self, at: Instant) {
        self.ready = self.shown.max(at) + DRAFT_QUIET;
    }

    /// An isolated Enter ends a run in the draft, even if it arrives much later.
    /// An Enter read with text stays a line break in that text.
    fn continues(&mut self, input: &AppInput, pass: PassContext, at: Instant) -> bool {
        let enter_key = matches!(input, AppInput::Key(k, _) if k.code == KeyCode::Enter);
        let enter = enter_key && pass.text_at.is_none() && !self.draft.text.pace.together(at);
        // With no draft or text in flight, keep ordinary question controls
        // (including an empty Enter) available immediately.
        if at > self.shown && !self.guarding_draft() && pass.text_at.is_none() && command_key(input)
        {
            return false;
        }
        if at >= self.ready && !(enter && self.pending) {
            self.pending = false;
            return false;
        }
        // Erasing an answer never goes on into the draft, but keys pressed
        // during the pause still count as typing before the answer.
        if self.edits == Edits::Answer && !enter_key && command_key(input) {
            self.after_text = true;
            return false;
        }
        self.restart(at);
        self.after_text = true;
        self.hint_due |= enter && (at > self.shown || !self.draft.text.is_empty());
        self.pending = !enter;
        true
    }

    fn edit(&mut self, mut input: AppInput, pass: PassContext) -> io::Result<()> {
        if self.edits == Edits::Cancelled && command_key(&input) {
            return Ok(());
        }
        if let AppInput::Key(key, _) = &mut input
            && key.kind == KeyEventKind::Repeat
        {
            key.kind = KeyEventKind::Press;
        }
        let before = self.draft.text.text().len();
        self.draft.handle(input, pass, "", &mut io::sink())?;
        if self.edits == Edits::Cancelled {
            return Ok(());
        }
        // New text starts another run, and its corrections belong to the draft.
        if self.draft.text.text().len() > before {
            self.edits = Edits::Draft;
        }
        self.hint_due = !self.draft.text.is_empty();
        Ok(())
    }

    fn cancel(&mut self, input: &AppInput, at: Instant) -> bool {
        if at > self.shown
            && !self.draft.text.is_empty()
            && matches!(input, AppInput::Key(k, _) if k.code == KeyCode::Esc && k.kind == KeyEventKind::Press)
        {
            self.edits = Edits::Cancelled;
            self.hint_due = false;
            self.after_text = true;
            return true;
        }
        false
    }
}

impl State {
    // The reader may already have dismissed an idle question.
    fn include_refused(&mut self) {
        let draft = match &mut self.saved {
            Some(saved) => &mut saved.draft,
            None => &mut self.field,
        };
        draft.include_refused(&mut self.refused);
    }

    #[cfg(test)]
    pub(super) fn with_editor(field: Editor) -> Self {
        Self {
            field,
            ..Self::default()
        }
    }

    fn hint_escape(
        &mut self,
        input: &AppInput,
        at: Instant,
        out: &mut impl Write,
    ) -> io::Result<()> {
        if let AppInput::Key(key, _) = input
            && key.code == KeyCode::Esc
            && key.kind == KeyEventKind::Press
            && let Some(saved) = &self.saved
            && at > saved.shown
            && saved.draft.text.is_empty()
            && self.refused.is_empty()
        {
            self.write_output(out, text::QUESTION_ESCAPE.as_bytes())?;
        }
        Ok(())
    }

    pub(super) fn handle(
        &mut self,
        input: AppInput,
        pass: PassContext,
        at: Instant,
        out: &mut impl Write,
    ) -> io::Result<Option<Input>> {
        let hinted = self.hint_deadline().is_some_and(|due| at >= due);
        self.hint_if_due(at, out)?;
        if !editor_key(&input) {
            return self.field.handle(input, pass, &self.label, out);
        }
        self.hint_escape(&input, at, out)?;
        let Some(saved) = &mut self.saved else {
            let action = self.field.handle(input, pass, &self.label, out)?;
            self.last_key = action.is_none().then_some(at);
            return Ok(action);
        };
        if saved.edits == Edits::Cancelled {
            saved.edit(input, pass)?;
            return Ok(None);
        }
        if matches!(&input, AppInput::Key(k, _) if k.code == KeyCode::Esc) {
            saved.draft.include_refused(&mut self.refused);
        }
        if saved.cancel(&input, at) {
            return self.field.interrupt(out);
        }
        if at >= saved.ready {
            saved.edits = Edits::Answer;
        }
        if self.field.text.is_empty()
            && !matches!(control(&input), Some('c' | 'd' | 'z'))
            && saved.continues(&input, pass, at)
        {
            if saved.pending {
                saved.draft.include_refused(&mut self.refused);
                saved.edit(input, pass)?;
            } else if at > saved.shown {
                // The same key may have just printed the notice of the timer.
                saved.hint_due &= !hinted;
                self.hint(out)?;
            }
            return Ok(None);
        }
        let action = self.field.handle(input, pass, &self.label, out)?;
        // A cursor key or deleting the entire answer leaves the first
        // character of the answer still to come.
        if self.field.text.is_empty() && saved.guarding_draft() {
            saved.restart(at);
        }
        if matches!(action, Some(Input::End))
            && !(saved.draft.text.is_empty() && self.refused.is_empty())
        {
            return Ok(None);
        }
        // With an idle, empty draft the reader can restore the editor as soon
        // as it submits the answer. The consumer may wake up a few keys later.
        if matches!(action, Some(Input::Submit(_))) && !saved.guarding_draft() {
            self.dismiss(out)?;
        }
        Ok(action)
    }

    pub(super) fn hint_deadline(&self) -> Option<Instant> {
        let saved = self.saved.as_ref()?;
        saved.hint_due.then_some(saved.ready)
    }

    pub(super) fn hint_if_due(&mut self, at: Instant, out: &mut impl Write) -> io::Result<()> {
        if self.hint_deadline().is_some_and(|due| at >= due) {
            self.hint(out)?;
        }
        Ok(())
    }

    fn hint(&mut self, out: &mut impl Write) -> io::Result<()> {
        if let Some(saved) = &mut self.saved
            && std::mem::take(&mut saved.hint_due)
        {
            let notice = if saved.draft.text.is_empty() {
                text::ANSWER_EMPTY
            } else {
                text::DRAFT_CONTINUED
            };
            self.write_output(out, notice.as_bytes())?;
        }
        Ok(())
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
    ) -> io::Result<bool> {
        self.field.screen.erase(out)?;
        // Take the key timestamp once. Showing the same question again
        // keeps the draft's paste metadata for editing and submission.
        let pasted = question
            && self.last_key.is_some()
            && !self.field.text.is_empty()
            && (self.field.marked || self.field.text.pace.came_fast());
        let draft = question.then(|| {
            let mut saved = std::mem::take(&mut self.field);
            std::mem::swap(&mut self.field.screen, &mut saved.screen);
            saved
        });
        label.clone_into(&mut self.label);
        out.write_all(label.as_bytes())?;
        self.field.screen.prompt(label);
        self.redraw(out)?;
        self.saved = draft.map(|draft| Saved::new(draft, self.last_key.take()));
        Ok(pasted)
    }

    pub(super) fn dismiss(&mut self, out: &mut impl Write) -> io::Result<bool> {
        self.field.screen.erase(out)?;
        self.label.clear();
        let after_text = self.saved.as_ref().is_some_and(|saved| saved.after_text);
        if let Some(Saved { mut draft, .. }) = self.saved.take() {
            std::mem::swap(&mut self.field.screen, &mut draft.screen);
            draft.dirty = false;
            self.field = draft;
        }
        self.redraw(out)?;
        Ok(after_text)
    }

    fn redraw(&mut self, out: &mut impl Write) -> io::Result<()> {
        if !self.field.text.is_empty() {
            self.field.screen.draw(out, &self.label, &self.field.text)?;
        }
        out.flush()
    }
}
