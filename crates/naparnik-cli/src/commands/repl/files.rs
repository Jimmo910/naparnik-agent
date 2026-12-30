//! Require a fresh code on a terminal:
//! neither a pipe, typeahead, a marked paste nor a generic "yes" is an answer.

use std::io::{self, IsTerminal as _, Write as _};
use std::time::Duration;

use naparnik_core::config::attachment_consent::Choice;
use naparnik_core::protocol::{Event, Op};
use naparnik_core::session::new_session_id;
use naparnik_core::slash::{Command, FileCommand, Input, files, parse_input_with, parse_with};
use tokio::sync::Mutex;

use super::{Read, Repl, Terminal, typed::Output};
use crate::attachments::{Progress, client_with_consent, text};
use crate::cli::AttachmentsCommand;
use crate::context::Context;
use crate::errors::{EXIT_ERROR, EXIT_OK};

pub(in crate::commands) async fn attachments(
    ctx: &Context,
    action: AttachmentsCommand,
) -> anyhow::Result<u8> {
    let (_, consent) = client_with_consent(ctx, ctx.key()?)?;
    let message = match action {
        AttachmentsCommand::Status => {
            let status = consent.status()?;
            if let Some(error) = status.unavailable {
                writeln!(
                    Output::plain(io::stderr()),
                    "{} {error}",
                    text::UPLOAD_UNAVAILABLE
                )?;
            }
            if status.saved {
                text::GRANTED
            } else {
                text::NOT_GRANTED
            }
        }
        AttachmentsCommand::Forget => {
            consent.withdraw()?;
            text::FORGOTTEN
        }
        AttachmentsCommand::Consent => {
            if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                anyhow::bail!(text::TERMINAL);
            }
            let question = consent.advance_question();
            let signal = crate::signals::terminated();
            let mut term = Terminal::new(crate::signals::Interrupts::new()?)?;
            let mut eof = false;
            let mut prompts = FilePrompts::new(&mut term, &mut eof);
            let allowed = tokio::select! {
                result = prompts.choice(question.text(), false) => result?,
                _ = signal => return Ok(crate::errors::EXIT_INTERRUPTED),
            };
            term.lines.check()?;
            if !allowed {
                term.lines.notice(text::UNCHANGED)?;
                return Ok(EXIT_ERROR);
            }
            question.answer(Choice::Allow)?;
            term.lines.say(text::GRANTED)?;
            return Ok(EXIT_OK);
        }
    };
    writeln!(Output::plain(io::stdout()), "{message}")?;
    Ok(EXIT_OK)
}

struct FilePrompts<'a> {
    term: &'a mut Terminal,
    eof: &'a mut bool,
    status: io::Result<()>,
    interactive: bool,
}

impl<'a> FilePrompts<'a> {
    fn new(term: &'a mut Terminal, eof: &'a mut bool) -> Self {
        Self {
            interactive: term.lines.drop_typeahead && io::stdout().is_terminal(),
            term,
            eof,
            status: Ok(()),
        }
    }

    // The dialogue checks for a saved stdin error on exit, just as for /rewind.
    fn line(&mut self, read: Read) -> Option<String> {
        match read {
            Read::Line(line) => Some(line),
            Read::Eof => {
                *self.eof = true;
                None
            }
            Read::Interrupted | Read::Due => {
                self.status = self.term.lines.say("");
                None
            }
        }
    }

    // The shared callback takes only a yes or no. Refuse first, then propagate
    // the original prompt error as soon as the operation returns.
    async fn confirm(&mut self, question: &str, read: bool) -> bool {
        if self.status.is_err() || *self.eof {
            return false;
        }
        match self.choice(question, read).await {
            Ok(allow) => allow,
            Err(error) => {
                self.status = Err(error);
                false
            }
        }
    }

    async fn choice(&mut self, question: &str, read: bool) -> io::Result<bool> {
        self.ask_code(question, read, false).await
    }

    async fn ask_code(&mut self, question: &str, read: bool, buffered: bool) -> io::Result<bool> {
        if !self.interactive {
            if !read {
                self.term.lines.say(question)?;
            }
            self.term.lines.notice(text::TERMINAL)?;
            return Ok(false);
        }
        let id = new_session_id();
        let code = &id[id.len() - 4..];
        let prompt = text::confirm(question, code);
        let read = self
            .term
            .ask_with_code(&prompt, buffered.then_some(code))
            .await?;
        Ok(self.line(read).as_deref() == Some(code))
    }
}

enum PathOffer {
    File(String),
    TextOnly(&'static str),
}

async fn check_line_path(
    path: &str,
    check: impl Future<Output = Result<String, &'static str>>,
    status: impl FnOnce(&'static str),
) -> Option<PathOffer> {
    tokio::pin!(check);
    let result = tokio::select! {
        biased;
        () = tokio::time::sleep(Duration::from_millis(150)) => {
            status(files::text::CHECKING_PATH);
            check.await
        }
        result = &mut check => result,
    };
    match result {
        Ok(name) => Some(PathOffer::File(name)),
        Err(reason) if files::path_token(path) => Some(PathOffer::TextOnly(reason)),
        Err(_) => None,
    }
}

enum PathAnswer {
    Attach(FileCommand),
    Text(String),
    Retry,
    Cancel,
}

impl PathOffer {
    fn prompt(&self, code: &str) -> String {
        match self {
            Self::File(name) => text::path_choice(&files::text::offer(name), Some(code)),
            Self::TextOnly(reason) => text::path_choice(reason, None),
        }
    }

    fn answer(&self, input: &str, answer: Option<&str>, code: &str) -> PathAnswer {
        match (self, answer) {
            (_, Some(text::SEND_PATH)) => PathAnswer::Text(input.to_owned()),
            (Self::File(_), Some(answer)) if answer == code => {
                PathAnswer::Attach(FileCommand::attach(input))
            }
            (Self::TextOnly(_), Some(answer)) if !answer.trim().is_empty() && answer != "\x1b" => {
                PathAnswer::Retry
            }
            _ => PathAnswer::Cancel,
        }
    }
}

impl Repl {
    fn path_sentence(&self, input: &str) -> bool {
        self.term.lines.drop_typeahead && files::slash_message(input, &self.session.workmate)
    }

    pub(super) fn parse_line(&self, input: &str) -> Input {
        if self.path_sentence(input) {
            return Input::Text(input.trim().to_owned());
        }
        parse_input_with(input, &self.session.workmate)
    }

    pub(super) async fn send_message(&mut self, text: String) -> anyhow::Result<()> {
        self.send(Op::UserInput { text })?;
        self.wait_for_answer().await
    }

    async fn wait_for_answer(&mut self) -> anyhow::Result<()> {
        self.wait(|e| {
            matches!(
                e,
                Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. }
            )
        })
        .await
        .map(drop)
    }

    pub(super) async fn file_command(&mut self, mut command: FileCommand) -> io::Result<()> {
        if self.ctx.child_command && crate::attachments::selects_file(&command) {
            self.term.lines.notice(text::CHILD_COMMAND)?;
            return Ok(());
        }
        let mut prompts = FilePrompts::new(&mut self.term, &mut self.eof);
        if command == FileCommand::Pick {
            let prompt = format!("{} > ", files::text::ASK_PATH);
            let read = prompts.term.read_until(&prompt, None, true).await?;
            let Some(path) = prompts.line(read) else {
                return Ok(());
            };
            command = FileCommand::attach(&path);
        }
        // Confirm the selection before opening the file, even with saved storage consent.
        if prompts.term.lines.drop_typeahead {
            let question = match &command {
                FileCommand::Add(path) => Some(files::text::offer(
                    &crate::attachments::path::display_name(path),
                )),
                FileCommand::Clipboard => Some(text::CLIPBOARD.to_owned()),
                _ => None,
            };
            if let Some(body) = question
                && !prompts.choice(&body, true).await?
            {
                let summary = self.session.uploads.lock().await.summary();
                self.term.lines.say(&summary)?;
                return Ok(());
            }
        }
        self.apply_file_command(command).await?;
        Ok(())
    }

    async fn apply_file_command(&mut self, command: FileCommand) -> io::Result<bool> {
        let mut uploads = self.session.uploads.lock().await;
        let policy = self.session.handle.policy.borrow().clone();
        let prompts = Mutex::new(FilePrompts::new(&mut self.term, &mut self.eof));
        let answers = &prompts;
        let list = command == FileCommand::List;
        let result = uploads
            .command(command, &self.ctx.cwd, &policy, |body: String| async move {
                answers.lock().await.confirm(&body, true).await
            })
            .await;
        prompts.into_inner().status?;
        let applied = result.is_ok();
        match result {
            Ok(Some(report)) => writeln!(self.term.lines.output(io::stdout()), "{report}")?,
            Ok(None) => {}
            Err(error) => writeln!(self.term.lines.output(io::stderr()), "{error}")?,
        }
        if !list {
            self.term.lines.say(&uploads.summary())?;
        }
        Ok(applied)
    }

    /// Only an input from the main prompt takes the current draft, never loop
    /// tasks, queued messages or a slash command's expansion.
    pub(super) async fn file_input(&mut self, input: &str) -> anyhow::Result<bool> {
        if self.offer_path(input).await? || self.path_hint(input)? {
            return Ok(true);
        }
        let command =
            parse_with(input, &self.session.workmate).filter(|_| !self.path_sentence(input));
        if matches!(command, Some(Command::New)) {
            self.session.uploads.lock().await.clear();
        }
        if input.starts_with('!')
            || command.is_some()
            || self.session.uploads.lock().await.is_empty()
        {
            return Ok(false);
        }
        self.send_files(input.trim()).await?;
        Ok(true)
    }

    async fn offer_path(&mut self, input: &str) -> anyhow::Result<bool> {
        if !self.term.lines.drop_typeahead || !io::stdout().is_terminal() || self.ctx.child_command
        {
            return Ok(false);
        }
        let Some(path) = files::path_in_draft(input, &self.session.workmate) else {
            return Ok(false);
        };
        let check = crate::attachments::path::inspect(path);
        let mut status = Ok(());
        let offer =
            check_line_path(path, check, |line| status = self.term.lines.notice(line)).await;
        status?;
        let Some(offer) = offer else {
            return Ok(false);
        };
        self.choose_path(input, &offer).await?;
        Ok(true)
    }

    async fn choose_path(&mut self, input: &str, offer: &PathOffer) -> anyhow::Result<()> {
        loop {
            let id = new_session_id();
            let code = &id[id.len() - 4..];
            let prompt = offer.prompt(code);
            let mut prompts = FilePrompts::new(&mut self.term, &mut self.eof);
            let read = prompts.term.ask(&prompt).await?;
            match offer.answer(input, prompts.line(read).as_deref(), code) {
                PathAnswer::Text(message) => return self.send_message(message).await,
                PathAnswer::Retry => self.term.lines.notice(text::PATH_ANSWER_RETRY)?,
                PathAnswer::Attach(file) => {
                    if self.apply_file_command(file).await? || self.eof {
                        return Ok(());
                    }
                }
                PathAnswer::Cancel => {
                    let mut out = self.term.lines.output(io::stdout());
                    writeln!(out, "{}", naparnik_core::display::sanitize(input))?;
                    let summary = self.session.uploads.lock().await.summary();
                    writeln!(out, "{summary}")?;
                    return Ok(());
                }
            }
        }
    }

    async fn send_files(&mut self, input: &str) -> anyhow::Result<()> {
        let mut uploads = self.session.uploads.lock().await;
        let policy = self.session.handle.policy.borrow().clone();
        uploads.keep_question(input);
        let prompts = Mutex::new(FilePrompts::new(&mut self.term, &mut self.eof));
        let answers = &prompts;
        let prepared = uploads
            .prepare(input.to_owned(), &policy, |body: String| async move {
                answers.lock().await.confirm(&body, false).await
            })
            .await;
        let prompts = prompts.into_inner();
        prompts.status?;
        if prepared.is_ok() && prompts.term.lines.buffered() {
            let count = prompts.term.lines.typeahead().len();
            prompts.term.paste_open |= count > 0;
            let question = text::buffered(&uploads.summary(), count);
            let mut prompts = FilePrompts::new(prompts.term, prompts.eof);
            if !prompts.ask_code(&question, false, true).await? {
                if let Ok(draft) = prepared {
                    uploads.defer(draft);
                }
                show_saved_draft(&self.term, text::CANCELLED, &uploads.summary())?;
                return Ok(());
            }
        }
        let sender = self.session.handle.attachment_sender();
        let result = prepared.and_then(|draft| uploads.send(&sender, draft, None));
        if let Err(error) = result {
            show_saved_draft(&self.term, &error, &uploads.summary())?;
            return Ok(());
        }
        drop(uploads);
        self.wait_for_answer().await
    }

    pub(super) fn file_in_turn(&mut self, input: &str) -> io::Result<bool> {
        if self.path_hint(input)? {
            return Ok(true);
        }
        if input == "\x1b" {
            if self.session.handle.sending_attachments() {
                let _ = self.send(Op::Interrupt);
            }
            return Ok(true);
        }
        let command =
            parse_with(input, &self.session.workmate).filter(|_| !self.path_sentence(input));
        if matches!(command, Some(Command::Files(_))) {
            self.renderer.close_line()?;
            self.term.lines.notice(files::text::BUSY)?;
            return Ok(true);
        }
        if command.is_none()
            && !input.starts_with('!')
            && let Ok(mut uploads) = self.session.uploads.try_lock()
            && !uploads.is_empty()
        {
            uploads.keep_question(input);
            self.renderer.close_line()?;
            self.term.lines.notice(files::text::BUSY)?;
            self.term.lines.say(&uploads.summary())?;
            return Ok(true);
        }
        Ok(false)
    }

    fn path_hint(&mut self, input: &str) -> io::Result<bool> {
        if self.path_sentence(input) || !files::bare_path(input, &self.session.workmate) {
            return Ok(false);
        }
        self.renderer.close_line()?;
        self.term.lines.notice(files::text::PATH_HINT)?;
        Ok(true)
    }

    pub(super) async fn file_event(
        &mut self,
        event: &Event,
        progress: &mut Progress,
    ) -> anyhow::Result<()> {
        if let Some(progress) = progress.update(event) {
            self.renderer.close_line()?;
            writeln!(self.term.lines.output(io::stderr()), "{progress}")?;
        }
        match event {
            Event::UserMessage { attachments, .. } if !attachments.is_empty() => {
                self.renderer.close_line()?;
                let mut uploads = self.session.uploads.lock().await;
                uploads.delivered(attachments);
                let mut out = self.term.lines.output(io::stdout());
                for (i, file) in attachments.iter().enumerate() {
                    let mark = files::text::mark(i, &file.filename, file.size_bytes);
                    writeln!(out, "{mark}")?;
                }
            }
            Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. } => {
                let mut uploads = self.session.uploads.lock().await;
                if let Some(question) = uploads.recover(&self.session.handle.attachment_sender()) {
                    uploads.keep_question(&question);
                    self.renderer.close_line()?;
                    let mut out = self.term.lines.output(io::stdout());
                    writeln!(out, "{}", files::text::DRAFT_SAVED)?;
                    writeln!(out, "{}", uploads.summary())?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn show_saved_draft(term: &Terminal, reason: &str, summary: &str) -> io::Result<()> {
    term.lines.notice(if reason == text::CANCELLED {
        text::UPLOAD_CANCELLED
    } else {
        reason
    })?;
    let mut out = term.lines.output(io::stdout());
    writeln!(out, "{}\n{summary}", files::text::DRAFT_SAVED)
}

#[cfg(test)]
mod tests {
    use super::super::{IdlePresses, Lines};
    use super::*;

    #[cfg(windows)]
    #[tokio::test]
    async fn a_sentence_starting_with_a_network_path_can_be_sent_verbatim() {
        for line in [
            r"\\disk.invalid\bases\Торговля выгрузи остатки в отчёт.xlsx",
            r"Z:\bases\Торговля выгрузи остатки в отчёт.xlsx",
        ] {
            let offer = crate::attachments::path::offer_with(line, |_| false, |_| panic!());
            let check = std::future::ready(offer);
            let choice = check_line_path(line, check, |_| {}).await.unwrap();
            let prompt = choice.prompt("1234");
            assert!(prompt.contains(line) && prompt.contains(text::SEND_PATH));
            assert!(matches!(
                choice.answer(line, Some("/text"), "1234"),
                PathAnswer::Text(message) if message == line
            ));
        }
    }

    #[test]
    fn only_the_displayed_code_selects_the_file() {
        let line = r#""Z:\my docs\scan.pdf""#;
        let choice = PathOffer::File("scan.pdf".into());
        for answer in [None, Some(""), Some("yes"), Some("text"), Some("123")] {
            assert!(matches!(
                choice.answer(line, answer, "1234"),
                PathAnswer::Cancel
            ));
        }
        assert!(matches!(
            choice.answer(line, Some("1234"), "1234"),
            PathAnswer::Attach(file) if file == FileCommand::attach(line)
        ));
        assert!(matches!(
            choice.answer(line, Some("/text"), "1234"),
            PathAnswer::Text(message) if message == line
        ));
    }

    #[tokio::test]
    async fn a_slow_drive_reports_progress_and_keeps_sentences_as_messages() {
        let mut status = Vec::new();
        let check = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            Err(files::text::PATH_TIMEOUT)
        };
        let sentence = "/docs/project найди отчёт.docx";
        let result = check_line_path(sentence, check, |line| status.push(line)).await;
        assert_eq!(status, [files::text::CHECKING_PATH]);
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn a_single_unavailable_path_offers_only_text_or_cancel() {
        for path in [
            r"C:\docs\scan.pdf",
            r#""C:\docs\my scan.pdf""#,
            r"/docs/my\ scan.pdf",
        ] {
            for reason in [files::text::PATH_TIMEOUT, files::text::PATH_UNAVAILABLE] {
                let check = std::future::ready(Err(reason));
                let choice = check_line_path(path, check, |_| {}).await.unwrap();
                let prompt = choice.prompt("1234");
                assert!(prompt.contains(reason) && prompt.contains("/attach"));
                assert!(prompt.contains("/text") && !prompt.contains("1234"));
                for answer in [None, Some(""), Some("\x1b"), Some("  \t ")] {
                    assert!(matches!(
                        choice.answer(path, answer, "1234"),
                        PathAnswer::Cancel
                    ));
                }
                for answer in ["~/docs/other.pdf", "1234", "yes"] {
                    assert!(matches!(
                        choice.answer(path, Some(answer), "1234"),
                        PathAnswer::Retry
                    ));
                }
                assert!(matches!(
                    choice.answer(path, Some("/text"), "1234"),
                    PathAnswer::Text(message) if message == path
                ));
            }
        }
    }

    #[tokio::test]
    async fn failed_reads_decline_both_file_questions_and_preserve_the_error() -> io::Result<()> {
        for outside in [false, true] {
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
            let mut term = Terminal {
                lines: Lines::new(rx, true),
                interrupts: crate::signals::Interrupts::new()?,
                presses: IdlePresses::new(),
                typed: String::new(),
                paste_open: false,
            };
            tx.send(Err(io::ErrorKind::ConnectionReset.into())).unwrap();
            tx.send(Ok("yes".into())).unwrap();
            let mut eof = false;
            let mut prompts = FilePrompts::new(&mut term, &mut eof);
            prompts.interactive = true;
            assert!(!prompts.confirm("question", outside).await);
            assert!(*prompts.eof);
            assert_eq!(
                prompts.term.lines.check().unwrap_err().kind(),
                io::ErrorKind::ConnectionReset
            );
        }
        Ok(())
    }

    #[test]
    fn progress_reports_each_tenth_and_processing_once_per_file() {
        let mut progress = Progress::default();
        for index in 1..=2 {
            for sent in 0..=100 {
                for repeat in [false, true] {
                    let event = Event::AttachmentProgress {
                        filename: "a.pdf".into(),
                        index,
                        total: 2,
                        sent,
                        size_bytes: 100,
                        processing: false,
                    };
                    assert_eq!(
                        progress.update(&event).is_some(),
                        sent.is_multiple_of(10) && !repeat
                    );
                }
            }
            let event = Event::AttachmentProgress {
                filename: "a.pdf".into(),
                index,
                total: 2,
                sent: 100,
                size_bytes: 100,
                processing: true,
            };
            assert!(progress.update(&event).is_some());
            assert!(progress.update(&event).is_none());
        }
    }
}
