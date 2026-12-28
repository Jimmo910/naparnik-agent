//! The field keeps text and file marks separate. Opening a path and uploading a
//! selection are two independent actions, both initiated at the keyboard.
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use naparnik_core::protocol::{Event, Op};
use naparnik_core::slash::{Command, FileCommand, files, shell_command};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::lines::wrap;
use super::{App, AppEffect};
use crate::host::{FileReply, FileRequest, HostRequest};
use crate::text;

mod question;
use question::Question;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Files {
    marks: Vec<String>,
    selected: Option<usize>,
    question: Option<Question>,
    waiting: bool,
    submitted: Option<String>,
    progress: Option<String>,
    pending_paste: Option<String>,
    adding_paste: Option<String>,
    kept_path: Option<String>,
}

impl std::fmt::Debug for Files {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Files")
            .field("count", &self.marks.len())
            .finish_non_exhaustive()
    }
}

impl Files {
    pub(super) fn inspecting(&self) -> bool {
        self.pending_paste.is_some()
    }

    pub(super) fn busy(&self) -> bool {
        self.waiting || self.asking()
    }

    pub(super) fn asking(&self) -> bool {
        self.question.is_some()
    }

    pub(super) fn lines(
        &self,
        width: u16,
        height: u16,
        now: Option<Instant>,
    ) -> Vec<Line<'static>> {
        self.question
            .as_ref()
            .map(|q| q.lines(width, height.saturating_sub(1), now))
            .unwrap_or_default()
    }
}

fn request(action: FileRequest) -> AppEffect {
    AppEffect::Host(HostRequest::FilesForMessage(action))
}

/// Why a key that asks for a paste pasted nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteProblem {
    NoText,
    /// More than this many MiB.
    TooLarge(usize),
    /// The clipboard cannot be read now.
    Busy,
}

impl App {
    /// Says why nothing was pasted. A window that takes no pastes says nothing.
    pub(super) fn paste_failed(&mut self, problem: PasteProblem, fx: &mut Vec<AppEffect>) {
        if self.dialog_open() && self.approval.is_none() {
            return;
        }
        let why = match problem {
            PasteProblem::NoText => text::PASTE_WITHOUT_TEXT.to_owned(),
            PasteProblem::TooLarge(mib) => text::paste_too_large(mib),
            PasteProblem::Busy => text::PASTE_BUSY.to_owned(),
        };
        self.note(&why, self.theme.warning(), fx);
    }

    pub(super) fn paste_noted(&mut self, pasted: &str, fx: &mut Vec<AppEffect>) {
        self.files.kept_path = None;
        self.flush_paste();
        if let Some(question) = &mut self.files.question {
            self.held = None;
            question.allow = false;
            if !self.keep_offer() {
                return;
            }
        }
        if self.dialog_open() {
            self.paste(pasted);
        } else if pasted.is_empty() {
            self.note(text::PASTE_WITHOUT_TEXT, self.theme.warning(), fx);
        } else {
            self.files.selected = None;
            if self.can_offer() && self.offer_candidate(pasted) {
                self.inspect_paste(pasted, fx);
            } else {
                self.paste(pasted);
            }
        }
    }

    fn offer_candidate(&self, pasted: &str) -> bool {
        files::dropped(pasted).is_some()
            && (!pasted.starts_with('/') || files::bare_path(pasted, &self.workmate.catalog))
    }

    fn inspect_paste(&mut self, pasted: &str, fx: &mut Vec<AppEffect>) {
        self.rewind.disarm();
        self.files.pending_paste = Some(pasted.to_owned());
        fx.push(request(FileRequest::Inspect(pasted.to_owned())));
    }

    /// With no paste markers, wait for Enter before inspecting the whole path.
    /// Only keys typed into an empty field can initiate this request.
    pub(super) fn path_enter(&mut self, line: &str, fx: &mut Vec<AppEffect>) -> bool {
        if self.files.kept_path.as_deref() == Some(line) {
            return false;
        }
        if self.input.direct_path && self.between_turns() && self.offer_candidate(line) {
            self.input.clear();
            self.inspect_paste(line, fx);
            return true;
        }
        if files::bare_path(line, &self.workmate.catalog) {
            self.note(files::text::PATH_HINT, self.theme.warning(), fx);
            return true;
        }
        false
    }

    fn can_offer(&self) -> bool {
        self.between_turns()
            && self.input.is_empty()
            && !self.input.is_popup_open()
            && !self.dialog_open()
    }

    /// The host checks the file off the input loop. A following keystroke or
    /// paste must see the first paste in the field, even on a slow filesystem.
    pub(super) fn flush_paste(&mut self) {
        if let Some(paste) = self.files.pending_paste.take() {
            self.input.paste(&paste);
        }
    }

    /// Continue editing an offered path. Permission questions have no paste.
    pub(super) fn keep_offer(&mut self) -> bool {
        let Some(paste) = self.files.question.as_mut().and_then(|q| q.paste.take()) else {
            return false;
        };
        self.files.question = None;
        self.held = None;
        self.input.paste(&paste);
        true
    }

    pub(super) fn reset_files(&mut self) {
        self.paste_guard.retry = None;
        self.flush_paste();
        self.keep_offer();
        if let Some(paste) = self.files.adding_paste.take() {
            self.input.paste(&paste);
        }
        self.files = Files::default();
    }

    /// Only a submission from the field can take this draft. Commands, scheduled
    /// messages, queue deliveries and mentions never consume its marks.
    pub(super) fn submit_noted(&mut self, message: String, fx: &mut Vec<AppEffect>) {
        let typed = self.input.take_typed();
        let command = self.parse(&message);
        let kept = self.files.kept_path.take().as_ref() == Some(&message)
            && matches!(command, Some(Command::Unknown(_)));
        if let Some(Command::Files(command)) = command {
            self.file_command(command, fx);
            return;
        }
        if kept && self.files.marks.is_empty() {
            self.submit_path_text(message, typed, fx);
            return;
        }
        if (!kept && command.is_some())
            || shell_command(&message).is_some()
            || self.files.marks.is_empty()
        {
            self.submit_typed(message, typed, fx);
            return;
        }
        if !self.between_turns() {
            self.input.bring_back(&[message]);
            self.note(files::text::BUSY, self.theme.warning(), fx);
            return;
        }
        self.files.waiting = true;
        self.files.submitted = Some(message.clone());
        self.follow_transcript_tail();
        fx.push(request(FileRequest::Send { message, typed }));
    }

    pub(super) fn file_command(&mut self, command: FileCommand, fx: &mut Vec<AppEffect>) {
        self.files.selected = None;
        if command == FileCommand::Pick {
            self.input.set_text("/attach ");
            self.note(text::FILE_PATH, self.theme.dim(), fx);
            return;
        }
        self.files.waiting = true;
        fx.push(request(FileRequest::Command(command)));
    }

    pub(super) fn clear_files(&mut self, fx: &mut Vec<AppEffect>) {
        if !self.files.marks.is_empty() {
            self.reset_files();
            self.file_command(FileCommand::Clear, fx);
        }
    }

    pub(super) fn file_reply(&mut self, reply: FileReply, fx: &mut Vec<AppEffect>) {
        match reply {
            FileReply::Inspected { paste, name } => {
                if self.files.pending_paste.as_ref() != Some(&paste) {
                    return;
                }
                if let Some(name) = name
                    && self.can_offer()
                    && self.offer_candidate(&paste)
                {
                    let body = files::text::offer(&name);
                    self.files.question =
                        Some(Question::new(body, self.files.pending_paste.take()));
                } else {
                    self.flush_paste();
                    if files::bare_path(&paste, &self.workmate.catalog) {
                        self.note(files::text::PATH_HINT, self.theme.warning(), fx);
                    }
                }
                return;
            }
            FileReply::Question(body) => self.files.question = Some(Question::new(body, None)),
            FileReply::Draft { marks, report } => {
                self.files.marks = marks;
                self.files.waiting = false;
                self.files.question = None;
                self.files.progress = None;
                if let Some(message) = self.files.submitted.take() {
                    self.input.bring_back(&[message]);
                }
                if let Some(paste) = self.files.adding_paste.take()
                    && report.is_err()
                {
                    self.input.paste(&paste);
                }
                match report {
                    Ok(Some(body)) => self.note_text(&body, fx),
                    Ok(None) => {}
                    Err(error) => self.note(&error, self.theme.warning(), fx),
                }
            }
        }
        self.held = None;
    }

    pub(super) fn file_event(&mut self, event: &Event, fx: &mut Vec<AppEffect>) {
        if let Some(progress) = files::text::progress(event) {
            self.files.progress = Some(progress);
        }
        match event {
            Event::TurnStarted => self.flush_paste(),
            Event::UserMessage { text, attachments } if !attachments.is_empty() => {
                let mut marks = Vec::new();
                for (i, file) in attachments.iter().enumerate() {
                    marks.push(files::text::mark(i, &file.filename, file.size_bytes));
                }
                self.echo(&format!("{}\n{text}", marks.join("  ")), fx);
                self.files = Files::default();
                fx.push(request(FileRequest::Delivered(attachments.clone())));
            }
            Event::Error { .. }
            | Event::TurnInterrupted
            | Event::TurnCompleted { .. }
            | Event::Warning { .. }
                if self.files.submitted.is_some() =>
            {
                fx.push(request(FileRequest::Recover))
            }
            _ => {}
        }
    }

    pub(super) fn file_key(&mut self, key: KeyEvent, burst: bool, fx: &mut Vec<AppEffect>) -> bool {
        if key.code != KeyCode::Enter || burst || !key.modifiers.is_empty() {
            self.files.kept_path = None;
        }
        if !key.modifiers.is_empty() || burst || self.input.is_popup_open() {
            return false;
        }
        if key.code == KeyCode::Enter
            && self.input.text().trim().is_empty()
            && !self.files.marks.is_empty()
        {
            self.note(files::text::QUESTION, self.theme.warning(), fx);
            return true;
        }
        if let Some(index) = self.files.selected.take() {
            match key.code {
                KeyCode::Delete | KeyCode::Backspace => {
                    self.file_command(FileCommand::Remove(index), fx)
                }
                KeyCode::Left => self.files.selected = Some(index.saturating_sub(1)),
                KeyCode::Right => {
                    self.files.selected = Some((index + 1).min(self.files.marks.len() - 1))
                }
                KeyCode::Esc | KeyCode::Down => {}
                _ => return false,
            }
            return true;
        }
        if key.code == KeyCode::Up && self.input.cursor() == 0 && !self.files.marks.is_empty() {
            self.files.selected = Some(0);
            return true;
        }
        false
    }

    pub(super) fn file_and_queue_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut rows = self.queue_lines(width);
        if self.files.asking()
            || self.approval.is_some()
            || (!self.files.waiting && self.dialog_open())
        {
            return rows;
        }
        let mut line = Line::default();
        for (index, mark) in self.files.marks.iter().enumerate() {
            let mut style = self.theme.bold();
            if self.files.selected == Some(index) {
                style = style.add_modifier(Modifier::REVERSED);
            }
            if index > 0 {
                line.push_span("  ");
            }
            line.push_span(Span::styled(mark.clone(), style));
        }
        if !self.files.marks.is_empty() {
            rows.extend(wrap(line, width));
        }
        if self.files.waiting {
            let status = self.files.progress.as_deref().unwrap_or(text::FILE_WAIT);
            rows.extend(wrap(Line::from(status.to_owned()), width));
        }
        rows
    }
}
