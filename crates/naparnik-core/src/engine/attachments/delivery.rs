//! Only a matching user echo or an unambiguous history entry confirms a file message.

use std::sync::Arc;

use naparnik_api::{
    ApiError, Attachment, AttachmentErrorCode, AttachmentStatus, EchoRole, ErrorKind, EventStream,
    StreamEvent,
};

use super::{State, Stop, failure, text};
use crate::engine::{gone, recover::Sent, send_with_retry};
use crate::server_tools;

impl Sent {
    pub(in crate::engine) fn needs_echo(&self) -> bool {
        !self.committed && !self.message.attachments().is_empty()
    }

    pub(in crate::engine) fn confirmed_by(
        &self,
        item: &Option<Result<StreamEvent, ApiError>>,
    ) -> bool {
        matches!(item, Some(Ok(StreamEvent::Echo {
            uuid, parent_uuid, role: EchoRole::UserWithAttachments { attachments }, ..
        })) if !uuid.is_empty() && parent_uuid == &self.message.parent_uuid
            && attachments == self.message.attachments())
    }
}

impl State {
    pub(in crate::engine) async fn open_stream(
        &mut self,
        conversation: &str,
        sent: &Sent,
        interruptible: bool,
    ) -> Result<EventStream, Stop> {
        let send = send_with_retry(
            Arc::clone(&self.backend),
            Arc::clone(&self.config.sleep),
            conversation.to_owned(),
            &sent.message,
        );
        if !interruptible {
            return Ok(self.while_closing(send).await?);
        }
        let send = self.started.clone().sending(&sent.message, send);
        match self.race_answer(send, sent).await? {
            Ok(stream) => Ok(stream),
            // Treat a lost response before the headers like a cut before the first echo.
            Err(e @ (ApiError::Network { .. } | ApiError::Timeout { .. })) if sent.needs_echo() => {
                Ok(Box::pin(futures_util::stream::once(async move { Err(e) })))
            }
            Err(e) => {
                self.check_approval_refusal(sent, &e);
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
        let reading = self
            .pending
            .as_ref()
            .is_some_and(|p| p.calls.iter().any(|c| server_tools::resource_tool(&c.name)));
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
        if let Err(Stop::Api(error)) = &result {
            if (sent.needs_echo() || reading) && matches!(error.status(), Some(403 | 404)) {
                self.verify_access(conversation, sent, error.kind()).await?;
            }
            if sent.needs_echo()
                && (error.attachment_code().is_some() || error.status() == Some(422))
            {
                return Err(self.file_refusal(error));
            }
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
            return failure(error.kind(), text::refused_message(error));
        };
        if error.attachment_code() == Some(AttachmentErrorCode::ProcessingFailed) {
            file.status = AttachmentStatus::Failed;
            self.update_upload(&file);
        }
        failure(error.kind(), text::refused(&file.filename, error))
    }

    /// A 404 for a missing file and a deleted chat have the same code. Only pass
    /// through a conversation 404 if all files exist and GET confirms the loss.
    async fn verify_access(
        &mut self,
        conversation: &str,
        sent: &Sent,
        refusal: ErrorKind,
    ) -> Result<(), Stop> {
        let client = self.file_client()?;
        for reference in sent.message.attachments() {
            let Some(file) = self.submitted_file(&reference.uuid) else {
                return Err(failure(ErrorKind::NotFound, text::MISSING.to_owned()));
            };
            let check = self.race(client.get_attachment(&reference.uuid)).await?;
            if !matches!(&check, Ok(meta) if meta.uuid == file.uuid && meta.status == AttachmentStatus::Ready)
            {
                let kind = check
                    .as_ref()
                    .err()
                    .map_or(ErrorKind::NotFound, ApiError::kind);
                self.files.forget(&file.uuid);
                return Err(failure(kind, text::inaccessible(&file.filename)));
            }
        }
        if refusal != ErrorKind::NotFound {
            return Err(failure(refusal, text::MISSING.to_owned()));
        }
        let check = self.race(client.get_conversation(conversation)).await?;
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
