use std::cell::Cell;

use naparnik_core::config::attachment_consent::Choice;
use ratatui::style::Style;

use super::super::ANSWER_DELAY;
use super::super::lines::question_lines;
use super::*;

pub(super) struct Question {
    body: String,
    pub(super) paste: Option<Editor>,
    pub(super) allow: bool,
    pub(super) refused: bool,
    offset: Cell<usize>,
    last: Cell<usize>,
    shown: Cell<Option<Instant>>,
}

impl Question {
    pub(super) fn new(body: String, paste: Option<Editor>) -> Self {
        Self {
            body,
            paste,
            allow: false,
            refused: false,
            offset: Cell::new(0),
            last: Cell::new(0),
            shown: Cell::new(None),
        }
    }

    pub(super) fn lines(
        &self,
        width: u16,
        height: u16,
        now: Option<Instant>,
    ) -> Vec<Line<'static>> {
        let rows = question_lines(&self.body, width);
        let room = usize::from(height.saturating_sub(2));
        self.last.set(rows.len().saturating_sub(room));
        let offset = self.offset.get().min(self.last.get());
        self.offset.set(offset);
        let mut visible: Vec<_> = rows.into_iter().skip(offset).take(room).collect();
        let (yes, no) = if self.paste.is_some() {
            (files::text::ADD, files::text::KEEP)
        } else {
            (Choice::Allow.label(), Choice::Cancel.label())
        };
        let selected = Style::default().add_modifier(Modifier::REVERSED);
        let choice = |name: &'static str, active| {
            if active {
                Span::styled(name, selected)
            } else {
                Span::raw(name)
            }
        };
        let actions = Line::from(vec![
            choice(yes, self.allow),
            Span::raw("  "),
            choice(no, !self.allow),
        ]);
        if room > 0 && actions.width() <= usize::from(width) && offset == self.last.get() {
            self.shown.set(self.shown.get().or(now));
        } else {
            self.shown.set(None);
        }
        visible.push(actions);
        visible.push(self.hint(width, offset < self.last.get()));
        visible
    }

    fn hint(&self, width: u16, more: bool) -> Line<'static> {
        let (keys, notice, compact) = match (more, self.refused) {
            (true, false) => return Line::from(text::FILE_MORE),
            (false, false) => return Line::from(text::FILE_KEYS),
            (true, true) => (
                text::FILE_MORE,
                text::FILE_REFUSED,
                text::FILE_SCROLL_REFUSED,
            ),
            (false, true) => (
                text::FILE_ARROWS,
                text::TEXT_REFUSED,
                text::FILE_CHOICE_REFUSED,
            ),
        };
        let hint = Line::from(format!("{keys} · {notice}"));
        if hint.width() <= usize::from(width) {
            hint
        } else {
            Line::from(compact)
        }
    }

    fn key(&mut self, key: KeyCode, at: Instant) -> bool {
        match key {
            KeyCode::PageUp | KeyCode::Up => self.offset.set(self.offset.get().saturating_sub(1)),
            KeyCode::PageDown | KeyCode::Down => self
                .offset
                .set((self.offset.get() + 1).min(self.last.get())),
            KeyCode::Left | KeyCode::Right | KeyCode::Enter
                if self
                    .shown
                    .get()
                    .is_some_and(|when| at.saturating_duration_since(when) >= ANSWER_DELAY) =>
            {
                if key == KeyCode::Enter {
                    return !self.refused;
                }
                self.refused = false;
                self.allow = key == KeyCode::Left;
            }
            _ => {}
        }
        false
    }
}

impl App {
    /// Enter reaches here only after the same quiet interval as the trust dialog.
    pub(in crate::app) fn file_window(
        &mut self,
        key: KeyEvent,
        at: Instant,
        burst: bool,
        fx: &mut Vec<AppEffect>,
    ) {
        let cancel = key.code == KeyCode::Esc
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL));
        let Some(question) = &mut self.files.question else {
            if cancel {
                fx.push(request(FileRequest::Cancel));
                if self.files.submitted.is_some() {
                    fx.push(AppEffect::SendOp(Op::Interrupt));
                }
            }
            return;
        };
        if !cancel && (burst || matches!(key.code, KeyCode::Char(_))) {
            question.allow = false;
            question.refused |= matches!(key.code, KeyCode::Char(_))
                || (key.code == KeyCode::Enter && self.paste_guard.dialog_char.is_some());
            return;
        }
        if !cancel && (!key.modifiers.is_empty() || !question.key(key.code, at)) {
            return;
        }
        let allow = question.allow && !cancel;
        let paste = question.paste.take();
        self.files.question = None;
        self.held = None;
        let Some(pasted) = paste else {
            fx.push(request(FileRequest::Answer(allow)));
            return;
        };
        if allow {
            self.file_command(FileCommand::attach(&pasted.expanded()), fx);
            self.files.adding_paste = Some(pasted);
        } else {
            self.files.kept_path = Some(pasted.expanded());
            let returned = self.last_key.max(self.last_tick).unwrap_or(at).max(at);
            self.input.restore_path(pasted, Some(returned));
        }
    }
}
