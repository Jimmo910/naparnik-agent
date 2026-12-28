use std::cell::Cell;

use naparnik_core::config::attachment_consent::Choice;
use ratatui::style::Style;

use super::super::ANSWER_DELAY;
use super::super::lines::question_lines;
use super::*;
use crate::input::PasteKind;

pub(super) struct Question {
    body: String,
    pub(super) paste: Option<String>,
    pub(super) allow: bool,
    offset: Cell<usize>,
    last: Cell<usize>,
    shown: Cell<Option<Instant>>,
}

impl Question {
    pub(super) fn new(body: String, paste: Option<String>) -> Self {
        Self {
            body,
            paste,
            allow: false,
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
        visible.push(Line::from(if offset < self.last.get() {
            text::FILE_MORE
        } else {
            text::FILE_KEYS
        }));
        visible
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
                    return true;
                }
                self.allow = key == KeyCode::Left;
            }
            _ => {}
        }
        false
    }
}

impl App {
    pub(in crate::app) fn pasted_file_command(
        &mut self,
        key: KeyEvent,
        at: Instant,
        previous: Option<(String, Instant)>,
        fx: &mut Vec<AppEffect>,
    ) -> bool {
        if !key.modifiers.is_empty() || !matches!(key.code, KeyCode::Enter | KeyCode::Tab) {
            return false;
        }
        let Some(kind) = self.input.pasted_command() else {
            return false;
        };
        let line = self.input.expanded_text();
        let selected = self.input.command_completion().unwrap_or(&line);
        if !matches!(self.parse(selected), Some(Command::Files(_))) {
            return false;
        }
        let hint = if kind == PasteKind::Burst && !line.contains('\n') {
            if key.code == KeyCode::Enter {
                if previous.is_some_and(|(command, shown)| {
                    command == line && at.saturating_duration_since(shown) >= ANSWER_DELAY
                }) {
                    return false;
                }
                self.files.retry_command = Some((line, at));
            }
            text::FILE_RETRY
        } else {
            text::FILE_TYPED
        };
        self.note(hint, self.theme.warning(), fx);
        true
    }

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
        if burst && !cancel {
            question.allow = false;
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
            self.file_command(FileCommand::attach(&pasted), fx);
            self.files.adding_paste = Some(pasted);
        } else {
            self.input.paste(&pasted);
        }
    }
}
