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
use crate::input::{Editor, InputAction};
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
    inspection: Option<Inspection>,
    adding_paste: Option<Editor>,
    kept_path: Option<KeptPath>,
}

struct KeptPath {
    text: String,
    chosen: bool,
}

struct Inspection {
    id: u64,
    path: String,
    enter: Option<Instant>,
}

impl std::fmt::Debug for Files {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.debug_struct("Files")
            .field("count", &self.marks.len())
            .finish_non_exhaustive()
    }
}

impl Files {
    pub(super) fn chosen_text(&self, line: &str) -> bool {
        self.kept_path
            .as_ref()
            .is_some_and(|path| path.chosen && path.text == line)
    }

    pub(super) fn inspecting(&self) -> bool {
        self.inspection.is_some()
    }

    pub(super) fn wait_for_path(&mut self, at: Instant) {
        if let Some(check) = &mut self.inspection {
            check.enter = Some(at);
        }
    }

    pub(super) fn stop_inspection(&mut self) {
        self.inspection = None;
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
        self.files.stop_inspection();
        if let Some(question) = &mut self.files.question {
            self.held = None;
            question.allow = false;
            question.refused = true;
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
            let empty = self.can_offer();
            self.paste(pasted);
            if empty && let Some(path) = files::path_in_draft(pasted, &self.workmate.catalog) {
                self.input.direct_path = true;
                if path == pasted && files::check_on_paste(path) {
                    self.inspect_paste(path, None, fx);
                }
            }
        }
    }

    fn inspect_paste(&mut self, path: &str, enter: Option<Instant>, fx: &mut Vec<AppEffect>) {
        self.rewind.disarm();
        self.next_inspection = self.next_inspection.wrapping_add(1);
        let id = self.next_inspection;
        self.files.inspection = Some(Inspection {
            id,
            path: path.to_owned(),
            enter,
        });
        fx.push(request(FileRequest::Inspect {
            id,
            path: path.to_owned(),
        }));
    }

    /// Keep the editor intact while the host checks the complete path.
    pub(super) fn path_enter(&mut self, line: &str, at: Instant, fx: &mut Vec<AppEffect>) -> bool {
        if self
            .files
            .kept_path
            .as_ref()
            .is_some_and(|p| p.text == line)
        {
            return false;
        }
        if self.input.direct_path
            && self.between_turns()
            && let Some(path) = files::path_in_draft(line, &self.workmate.catalog)
        {
            if !files::check_on_paste(path)
                && self.input.pace().needs_confirmation(false)
                && self.confirm_input(line.to_owned(), at, text::NETWORK_PATH_RETRY, fx)
            {
                return true;
            }
            self.inspect_paste(path, Some(at), fx);
            return true;
        }
        if files::bare_path(line, &self.workmate.catalog) && files::path_token(line) {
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

    fn inspected(
        &mut self,
        id: u64,
        result: Result<String, &'static str>,
        fx: &mut Vec<AppEffect>,
    ) {
        let Some(check) = self.files.inspection.take_if(|check| check.id == id) else {
            return;
        };
        if !self.between_turns() || self.dialog_open() {
            return;
        }
        let draft = self.input.expanded_text();
        if files::path_in_draft(&draft, &self.workmate.catalog) != Some(check.path.as_str()) {
            return;
        }
        let failure = match result {
            Ok(name) => {
                let path = self.input.take_path();
                self.files.question = Some(Question::new(files::text::offer(&name), Some(path)));
                return;
            }
            Err(reason) => reason,
        };
        self.files.kept_path = Some(KeptPath {
            text: draft.clone(),
            chosen: false,
        });
        if !files::path_token(&draft) {
            if let Some(at) = check.enter {
                self.resume_message(draft, at, fx);
            }
            return;
        }
        self.input.pace().require_confirmation();
        if let Some(at) = check.enter {
            self.confirm_input(draft, at, &format!("{failure}\n{}", text::PATH_RETRY), fx);
        } else {
            self.note(failure, self.theme.warning(), fx);
        }
    }

    /// Complete the user's separate Enter on the unchanged text.
    fn resume_message(&mut self, draft: String, at: Instant, fx: &mut Vec<AppEffect>) {
        if self.input.pace().needs_confirmation(false) {
            self.confirm_input(draft, at, text::MESSAGE_RETRY, fx);
        } else if let InputAction::Submit(message) = self.input.submit() {
            self.submit_noted(message, fx);
        }
    }

    /// Continue editing an offered path. Permission questions have no paste.
    pub(super) fn keep_offer(&mut self) -> bool {
        let Some(paste) = self.files.question.as_mut().and_then(|q| q.paste.take()) else {
            return false;
        };
        self.files.question = None;
        self.held = None;
        self.input.restore_path(paste);
        true
    }

    pub(super) fn reset_files(&mut self) {
        self.paste_guard.retry = None;
        self.keep_offer();
        if let Some(paste) = self.files.adding_paste.take() {
            self.input.restore_path(paste);
        }
        self.files = Files::default();
    }

    /// Only a submission from the field can take this draft. Commands, scheduled
    /// messages, queue deliveries and mentions never consume its marks.
    pub(super) fn submit_noted(&mut self, message: String, fx: &mut Vec<AppEffect>) {
        let typed = self.input.take_typed();
        let command = self.parse(&message);
        let kept_path = self.files.kept_path.take();
        let kept = matches!(command, Some(Command::Unknown(_)))
            && (kept_path.is_some_and(|p| p.text == message)
                || files::slash_message(&message, &self.workmate.catalog));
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
            FileReply::Inspected { id, result } => {
                self.inspected(id, result, fx);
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
                    self.input.restore_path(paste);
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
            Event::TurnStarted => self.files.stop_inspection(),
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
