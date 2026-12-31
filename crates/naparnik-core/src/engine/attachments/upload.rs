use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use naparnik_api::{Attachment, AttachmentStatus, Client, ErrorKind};
use tokio::sync::mpsc::UnboundedSender;

use super::{Snapshot, State, Stop, failure, refusal, text, valid_uuid};
use crate::engine::ToolQuestion;
use crate::protocol::{ApprovalKind, Event};

const POLL: Duration = Duration::from_secs(3);
const WAIT: Duration = Duration::from_secs(4 * 60);

struct Progress {
    events: UnboundedSender<Event>,
    index: usize,
    total: usize,
    size: u64,
}

impl Progress {
    fn report(&self, name: &str, sent: u64, processing: bool) {
        let _ = self.events.send(Event::AttachmentProgress {
            filename: name.to_owned(),
            index: self.index + 1,
            total: self.total,
            sent,
            size_bytes: self.size,
            processing,
        });
    }
}

impl State {
    pub(in crate::engine) async fn prepare_question(&mut self, input: &str) -> Result<(), Stop> {
        let Some(draft) = &self.files.draft else {
            self.user_message(input.to_owned(), Vec::new());
            return Ok(());
        };
        if input.trim().is_empty() {
            return Err(failure(ErrorKind::Validation, text::QUESTION.to_owned()));
        }
        let total = draft.files.len();
        if !(1..=10).contains(&total) {
            return Err(failure(ErrorKind::Validation, text::COUNT.to_owned()));
        }
        let client = self.file_client()?;
        // The budget question can outlive consent or the original selection.
        // Recheck the entire set before putting even one file on the service.
        for index in 0..total {
            self.open_snapshot(index).await?;
        }
        for index in 0..total {
            self.prepare_file(&client, index, total).await?;
        }
        Ok(())
    }

    pub(super) fn file_client(&self) -> Result<Client, Stop> {
        self.backend
            .attachment_client()
            .ok_or_else(|| failure(ErrorKind::Other, text::UNAVAILABLE.to_owned()))
    }

    async fn open_snapshot(&mut self, index: usize) -> Result<Snapshot, Stop> {
        let file = self.files.file(index)?;
        let name = file.filename.clone();
        let open = Arc::clone(&file.open);
        let policy = self.policy.clone();
        let read = tokio::task::spawn_blocking(move || open(&policy));
        self.race(read)
            .await?
            .map_err(|_| failure(ErrorKind::Validation, text::recheck(&name)))?
            .map_err(|reason| failure(ErrorKind::Validation, reason))
    }

    async fn prepare_file(
        &mut self,
        client: &Client,
        index: usize,
        total: usize,
    ) -> Result<(), Stop> {
        let reader = self.open_snapshot(index).await?;
        let file = self.files.file(index)?;
        let name = file.filename.clone();
        let size = file.size_bytes();
        let progress = Progress {
            events: self.events.clone(),
            index,
            total,
            size,
        };
        let previous = file
            .uploaded()
            .filter(|f| f.status != AttachmentStatus::Failed)
            .cloned();
        let mut uploaded = if let Some(file) = previous {
            file
        } else {
            self.upload_file(client, &name, reader, progress).await?
        };
        if !valid_uuid(&uploaded.uuid) {
            return Err(failure(ErrorKind::Decode, text::inaccessible(&name)));
        }
        self.files.remember(index, &uploaded);
        // A forced signal exit does not drain the engine's final notices.
        if self.config.non_interactive {
            self.emit(Event::Notice {
                message: text::accepted(&uploaded.filename),
            });
        }
        if !matches!(
            uploaded.status,
            AttachmentStatus::Ready | AttachmentStatus::Failed
        ) {
            uploaded = self.wait_ready(client, &uploaded).await?;
            self.files.remember(index, &uploaded);
        }
        if uploaded.status == AttachmentStatus::Failed {
            return Err(failure(
                ErrorKind::Validation,
                text::failed(&uploaded.filename),
            ));
        }
        Ok(())
    }

    async fn upload_file(
        &mut self,
        client: &Client,
        name: &str,
        reader: Snapshot,
        progress: Progress,
    ) -> Result<Attachment, Stop> {
        progress.report(name, 0, false);
        let label = name.to_owned();
        // race drops the request on interrupt, also stopping the client's body reader.
        let request = client.upload_attachment(
            name,
            progress.size,
            reader,
            move |n| progress.report(&label, n, false),
            pending(),
        );
        match self.race(request).await? {
            Ok(file) => Ok(file),
            Err(error) => {
                let reason = if error.error.status() == Some(429) {
                    // The stored message uses raw seconds, including the historic fallback.
                    text::rate_limit(name, error.retry_after.unwrap_or(POLL).as_secs())
                } else {
                    text::refused(name, &error.error)
                };
                Err(refusal(&error.error, Some(name), reason))
            }
        }
    }

    pub(super) async fn wait_ready(
        &mut self,
        client: &Client,
        file: &Attachment,
    ) -> Result<Attachment, Stop> {
        let name = &file.filename;
        if let Some(draft) = &self.files.draft
            && let Some(index) = draft
                .files
                .iter()
                .position(|f| f.uploaded().is_some_and(|m| m.uuid == file.uuid))
        {
            let progress = Progress {
                events: self.events.clone(),
                index,
                total: draft.files.len(),
                size: file.size_bytes,
            };
            progress.report(name, file.size_bytes, true);
        }
        loop {
            let poll = client.wait_for_attachment(&file.uuid, POLL, WAIT, pending());
            match self.race(poll).await? {
                Ok(Some(result)) if result.uuid == file.uuid => return Ok(result),
                Ok(Some(_)) => return Err(failure(ErrorKind::Decode, text::inaccessible(name))),
                Err(error) => return Err(refusal(&error, Some(name), text::refused(name, &error))),
                Ok(None) => self.ask_to_wait(name).await?,
            }
        }
    }

    async fn ask_to_wait(&mut self, name: &str) -> Result<(), Stop> {
        if self.config.non_interactive {
            return Err(failure(ErrorKind::Timeout, text::inaccessible(name)));
        }
        let question = ToolQuestion {
            reason: Some(text::wait(name)),
            ..ToolQuestion::new(ApprovalKind::ContinueTurn, name.to_owned())
        };
        if self.ask(None, question).await?.allows() {
            Ok(())
        } else {
            Err(Stop::Interrupted)
        }
    }
}

impl super::Files {
    fn file(&self, index: usize) -> Result<&super::UploadFile, Stop> {
        self.draft
            .as_ref()
            .and_then(|d| d.files.get(index))
            .ok_or_else(|| failure(ErrorKind::Validation, text::COUNT.to_owned()))
    }

    pub(super) fn remember(&mut self, index: usize, file: &Attachment) {
        if let Some(entry) = self.draft.as_mut().and_then(|d| d.files.get_mut(index)) {
            entry.uploaded = Some(file.clone());
        }
    }
}
