//! Only a matching user echo or an unambiguous history entry confirms a file message.

use std::sync::Arc;

use naparnik_api::{
    ApiError, Attachment, AttachmentErrorCode, AttachmentStatus, EchoRole, ErrorKind, EventStream,
    StreamEvent,
};

use super::{State, Stop, failure, refusal, text};
use crate::engine::{diagnostics::send_with_retry, gone, recover::Sent};
use crate::server_tools;

impl Sent {
    pub(in crate::engine) fn needs_echo(&self) -> bool {
        !self.committed && !self.message.attachments().is_empty()
    }
}

impl State {
    /// The service can close an earlier call before echoing our question.
    /// Its echo and optional diagnostics must not become our recovery point.
    pub(in crate::engine) fn skip_ignored(
        &mut self,
        item: &Option<Result<StreamEvent, ApiError>>,
        after_ignored: &mut bool,
    ) -> bool {
        match item {
            Some(Ok(StreamEvent::Echo {
                role: EchoRole::Tool,
                status: Some(status),
                ..
            })) if status == "ignored" => {
                *after_ignored = true;
                true
            }
            Some(Ok(StreamEvent::Diagnostics(report))) if std::mem::take(after_ignored) => {
                self.on_diagnostics(report);
                true
            }
            _ => false,
        }
    }
}

impl Sent {
    pub(in crate::engine) fn confirmed_by(
        &self,
        item: &Option<Result<StreamEvent, ApiError>>,
    ) -> bool {
        matches!(item, Some(Ok(StreamEvent::Echo {
            uuid, role: EchoRole::UserWithAttachments { attachments }, ..
        })) if !uuid.is_empty() && attachments == self.message.attachments())
    }
}

impl State {
    pub(in crate::engine) async fn open_stream(
        &mut self,
        conversation: &str,
        sent: &Sent,
        interruptible: bool,
    ) -> Result<EventStream, Stop> {
        let mut posting = false;
        let send = send_with_retry(
            Arc::clone(&self.backend),
            Arc::clone(&self.config.sleep),
            conversation.to_owned(),
            &sent.message,
            |started| posting = started,
        );
        if !interruptible {
            let result = self.while_closing(send).await;
            if let Err(error) = &result {
                self.verify_access(conversation, sent, error, false).await?;
            }
            return Ok(result?);
        }
        let send = self.started.clone().sending(&sent.message, send);
        let result = self.race_answer(send, sent).await;
        if sent.needs_echo() {
            self.files.uncertain = posting;
        }
        match result? {
            Ok(stream) => Ok(stream),
            // Treat a lost response before the headers like a cut before the first echo.
            Err(e @ (ApiError::Network { .. } | ApiError::Timeout { .. })) if sent.needs_echo() => {
                Ok(Box::pin(futures_util::stream::once(async move { Err(e) })))
            }
            Err(e) => {
                self.check_approval_refusal(sent, &e);
                self.verify_access(conversation, sent, &e, true).await?;
                Err(e.into())
            }
        }
    }

    pub(in crate::engine) async fn unconfirmed(
        &mut self,
        conversation: &str,
        sent: &mut Sent,
        item: Option<Result<StreamEvent, ApiError>>,
    ) -> Result<(), Stop> {
        let error = match item {
            Some(Err(e)) if !matches!(e, ApiError::Decode { .. }) => e,
            _ => ApiError::Network {
                message: text::UNCERTAIN.to_owned(),
            },
        };
        self.after_cut(conversation, sent, error, true).await
    }

    pub(in crate::engine) async fn deliver(
        &mut self,
        conversation: &str,
        sent: &mut Sent,
    ) -> Result<(), Stop> {
        let mut result = self.send_and_read(conversation, sent, true).await;
        if let Err(Stop::Api(error)) = &result
            && sent.needs_echo()
            && error.status() == Some(409)
            && error.attachment_code() == Some(AttachmentErrorCode::NotReady)
            && let Some(details) = error.attachment()
            && let Some(file) = self.submitted_file(&details.attachment_uuid)
        {
            // This specific refusal is the only extra retry. Never follow a foreign UUID.
            self.recheck(file, &details.status).await?;
            result = self.send_and_read(conversation, sent, true).await;
        }
        if let Err(Stop::Api(error)) = &result
            && sent.needs_echo()
            && (error.attachment_code().is_some() || error.status() == Some(422))
        {
            return Err(self.file_refusal(error));
        }
        result
    }

    fn submitted_file(&self, uuid: &str) -> Option<Attachment> {
        self.files
            .draft
            .as_ref()?
            .files
            .iter()
            .filter_map(|f| f.uploaded())
            .find(|file| file.uuid == uuid)
            .cloned()
    }

    async fn recheck(
        &mut self,
        mut file: Attachment,
        status: &AttachmentStatus,
    ) -> Result<(), Stop> {
        file.status = status.clone();
        self.update_upload(&file);
        if file.status != AttachmentStatus::Failed {
            file = self.wait_ready(&self.file_client()?, &file).await?;
            self.update_upload(&file);
        }
        if file.status == AttachmentStatus::Ready {
            Ok(())
        } else {
            Err(failure(ErrorKind::Validation, text::failed(&file.filename)))
        }
    }

    fn update_upload(&mut self, file: &Attachment) {
        if let Some(draft) = &mut self.files.draft {
            for entry in &mut draft.files {
                if entry.uploaded().is_some_and(|f| f.uuid == file.uuid) {
                    entry.uploaded = Some(file.clone());
                }
            }
        }
    }

    fn file_refusal(&mut self, error: &ApiError) -> Stop {
        let Some(mut file) = error
            .attachment()
            .and_then(|a| self.submitted_file(&a.attachment_uuid))
        else {
            return refusal(error, None, text::refused_message(error));
        };
        if error.attachment_code() == Some(AttachmentErrorCode::ProcessingFailed) {
            file.status = AttachmentStatus::Failed;
            self.update_upload(&file);
        }
        refusal(
            error,
            Some(&file.filename),
            text::refused(&file.filename, error),
        )
    }

    async fn check_files(&mut self, sent: &Sent) -> Result<(), Stop> {
        let client = self.file_client()?;
        for reference in sent.message.attachments() {
            let Some(file) = self.submitted_file(&reference.uuid) else {
                return Err(failure(ErrorKind::NotFound, text::MISSING.to_owned()));
            };
            let check = self.race(client.get_attachment(&reference.uuid)).await?;
            if !matches!(&check, Ok(meta) if meta.uuid == file.uuid && meta.status == AttachmentStatus::Ready)
            {
                let message = text::inaccessible(&file.filename);
                if let Err(error) = check {
                    if error.status() == Some(404) {
                        self.files.forget(&file.uuid);
                    }
                    return Err(refusal(&error, Some(&file.filename), message));
                }
                return Err(failure(ErrorKind::NotFound, message));
            }
        }
        Ok(())
    }

    async fn verify_access(
        &mut self,
        conversation: &str,
        sent: &Sent,
        error: &ApiError,
        interruptible: bool,
    ) -> Result<(), Stop> {
        if sent.needs_echo() && matches!(error.status(), Some(403 | 404)) {
            self.check_files(sent).await?;
        }
        if !gone::is_gone(error) {
            return Ok(());
        }
        let reading = self
            .pending
            .as_ref()
            .is_some_and(|p| p.calls.iter().any(|c| server_tools::resource_tool(&c.name)));
        if sent.needs_echo() || reading || self.files.history.has_files(conversation) {
            self.confirm_missing_chat(conversation, interruptible)
                .await?;
        }
        Ok(())
    }

    /// Only a separate GET can disambiguate a missing chat from missing storage.
    pub(in crate::engine) async fn confirm_missing_chat(
        &mut self,
        conversation: &str,
        interruptible: bool,
    ) -> Result<(), Stop> {
        let backend = Arc::clone(&self.backend);
        let request = backend.get_conversation(conversation);
        let check = if interruptible {
            self.race(request).await?
        } else {
            self.while_closing(request).await
        };
        if check.as_ref().is_err_and(gone::is_gone) {
            return Ok(());
        }
        Err(failure(ErrorKind::NotFound, text::MISSING.to_owned()))
    }
}

impl super::Files {
    fn forget(&mut self, uuid: &str) {
        if let Some(draft) = &mut self.draft {
            for entry in &mut draft.files {
                if entry.uploaded().is_some_and(|f| f.uuid == uuid) {
                    entry.uploaded = None;
                }
            }
        }
    }
}
