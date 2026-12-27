//! The line dialog has no key events. Require a fresh code on a terminal:
//! neither a pipe, typeahead, a marked paste nor a generic "yes" is an answer.

use std::io::{IsTerminal as _, Write as _};

use naparnik_core::protocol::{Event, Op};
use naparnik_core::session::new_session_id;
use naparnik_core::slash::{Command, FileCommand, files, parse_with};

use super::{Read, Repl, Terminal};
use crate::attachments::text;

enum Action {
    Allow,
    Keep,
    Cancel,
}

struct PasteGuard;

impl Drop for PasteGuard {
    fn drop(&mut self) {
        let _ = std::io::stdout().write_all(b"\x1b[?2004l");
        let _ = std::io::stdout().flush();
    }
}

impl Terminal {
    async fn file_answer(&mut self, question: &str, read: bool) -> bool {
        matches!(self.choice(question, read, false).await, Action::Allow)
    }

    async fn choice(&mut self, question: &str, read: bool, offer: bool) -> Action {
        if !self.lines.drop_typeahead || !std::io::stdout().is_terminal() {
            if !read {
                println!("{question}");
            }
            eprintln!("{}", text::TERMINAL);
            return Action::Cancel;
        }
        let id = new_session_id();
        let code = &id[id.len() - 4..];
        let prompt = text::confirm(question, code, offer);
        let _paste = PasteGuard;
        match self.ask(&prompt).await {
            Read::Line(line) if line == code => Action::Allow,
            Read::Line(line) if offer && line == format!("-{code}") => Action::Keep,
            _ => Action::Cancel,
        }
    }
}

impl Repl {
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

    pub(super) async fn file_command(&mut self, mut command: FileCommand) {
        if command == FileCommand::Pick {
            let prompt = format!("{} > ", files::text::ASK_PATH);
            command = match self.term.read_line(&prompt).await {
                Read::Line(path) => FileCommand::attach(&path),
                _ => FileCommand::Pick,
            };
        }
        // A line terminal cannot distinguish a typed /attach from a multiline paste.
        // Confirm the selection before opening the file, even with saved storage consent.
        if self.term.lines.drop_typeahead {
            let question = match &command {
                FileCommand::Add(path) => {
                    Some(files::text::offer(naparnik_api::attachment_filename(path)))
                }
                FileCommand::Clipboard => Some(text::CLIPBOARD.to_owned()),
                _ => None,
            };
            if let Some(body) = question
                && !self.term.file_answer(&body, true).await
            {
                println!("{}", self.session.uploads.lock().await.summary());
                return;
            }
        }
        self.apply_file_command(command).await;
    }

    async fn apply_file_command(&mut self, command: FileCommand) {
        let mut uploads = self.session.uploads.lock().await;
        let policy = self.session.handle.policy.borrow().clone();
        let term = &tokio::sync::Mutex::new(&mut self.term);
        let list = command == FileCommand::List;
        let result = uploads
            .command(command, &self.ctx.cwd, &policy, |body: String| async move {
                term.lock().await.file_answer(&body, true).await
            })
            .await;
        match result {
            Ok(Some(report)) => println!("{report}"),
            Ok(None) => {}
            Err(error) => eprintln!("{error}"),
        }
        if !list {
            println!("{}", uploads.summary());
        }
    }

    /// Only an input from the main prompt takes the current draft, never loop
    /// tasks, queued messages or a slash command's expansion.
    pub(super) async fn file_input(&mut self, input: &str) -> anyhow::Result<bool> {
        let command = parse_with(input, &self.session.workmate);
        if matches!(command, Some(Command::New)) {
            self.session.uploads.lock().await.clear();
        }
        if input.starts_with('!') || !matches!(command, None | Some(Command::Unknown(_))) {
            return Ok(false);
        }
        if let Some(path) = files::dropped(input) {
            let offer = files::text::offer(naparnik_api::attachment_filename(path));
            if !self.term.lines.drop_typeahead {
                eprintln!("{}", text::USE_ATTACH);
                return Ok(true);
            }
            match self.term.choice(&offer, true, true).await {
                Action::Allow => {
                    self.apply_file_command(FileCommand::Add(path.to_owned()))
                        .await;
                    return Ok(true);
                }
                Action::Cancel => return Ok(true),
                Action::Keep => {}
            }
        } else if command.is_some() {
            return Ok(false);
        }
        if self.session.uploads.lock().await.is_empty() {
            if command.is_some() {
                self.send_message(input.to_owned()).await?;
                return Ok(true);
            }
            return Ok(false);
        }
        self.send_files(input.trim()).await?;
        Ok(true)
    }

    async fn send_files(&mut self, input: &str) -> anyhow::Result<()> {
        let mut uploads = self.session.uploads.lock().await;
        let policy = self.session.handle.policy.borrow().clone();
        uploads.keep_question(input);
        let prepared = {
            let term = &tokio::sync::Mutex::new(&mut self.term);
            uploads
                .prepare(input.to_owned(), &policy, |body: String| async move {
                    term.lock().await.file_answer(&body, false).await
                })
                .await
        };
        let sender = self.session.handle.attachment_sender();
        let result = prepared.and_then(|draft| uploads.send(&sender, draft, None));
        if let Err(error) = result {
            eprintln!("{error}");
            println!("{}", uploads.summary());
            return Ok(());
        }
        drop(uploads);
        self.wait_for_answer().await
    }

    pub(super) fn file_in_turn(&mut self, input: &str) -> bool {
        if input == "\x1b" {
            let _ = self.session.handle.ops.send(Op::Interrupt);
            return true;
        }
        let command = parse_with(input, &self.session.workmate);
        if matches!(command, Some(Command::Files(_))) || files::dropped(input).is_some() {
            eprintln!("{}", files::text::BUSY);
            return true;
        }
        if command.is_none()
            && !input.starts_with('!')
            && let Ok(mut uploads) = self.session.uploads.try_lock()
            && !uploads.is_empty()
        {
            uploads.keep_question(input);
            eprintln!("{}", files::text::BUSY);
            println!("{}", uploads.summary());
            return true;
        }
        false
    }

    pub(super) async fn file_event(&mut self, event: &Event) -> anyhow::Result<()> {
        if let Some(progress) = files::text::progress(event) {
            self.renderer.close_line()?;
            eprintln!("{progress}");
        }
        match event {
            Event::UserMessage { attachments, .. } if !attachments.is_empty() => {
                self.renderer.close_line()?;
                let mut uploads = self.session.uploads.lock().await;
                uploads.delivered(attachments);
                for (i, file) in attachments.iter().enumerate() {
                    println!("{}", files::text::mark(i, &file.filename, file.size_bytes));
                }
            }
            Event::TurnCompleted { .. } | Event::TurnInterrupted | Event::Error { .. } => {
                let mut uploads = self.session.uploads.lock().await;
                if let Some(question) = uploads.recover(&self.session.handle.attachment_sender()) {
                    uploads.keep_question(&question);
                    self.renderer.close_line()?;
                    println!("{}", uploads.summary());
                }
            }
            _ => {}
        }
        Ok(())
    }
}
