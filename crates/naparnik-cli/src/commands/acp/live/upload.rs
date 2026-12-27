//! Permission requests before handing the user's batch to the engine. The session
//! remains cancellable through preparation, including while waiting for the editor.

use naparnik_core::engine::AttachmentDraft;
use naparnik_core::permissions::attachments::ReadReason;
use naparnik_core::session::new_session_id;
use serde_json::json;

use super::{Commands, Failure, INTERNAL_ERROR, Live, Pending, prompt, text, view};
use crate::attachments::text as messages;
use crate::commands::acp::files::{self, Binary};

impl Live {
    pub(super) async fn file_input(&mut self, blocks: Vec<prompt::Block>, commands: &mut Commands) {
        if self.ctx.child_command {
            return self.finish_command(messages::CHILD_COMMAND);
        }
        let mut files = Vec::new();
        let mut ordinary = Vec::new();
        for block in blocks {
            match block {
                prompt::Block::Binary(file) => files.push(file),
                other => ordinary.push(other),
            }
        }
        let message = self.message(ordinary);
        let result = self
            .beside(commands, self.prepare_files(message, files))
            .await;
        match result {
            None => self.end("cancelled"),
            Some(Ok(Ok(draft))) => {
                self.progress = Default::default();
                self.submit(Pending::Files(draft));
            }
            Some(Ok(Err(reason))) => self.finish_command(&reason),
            Some(Err(failure)) => {
                if let Some(turn) = self.turn.take() {
                    self.peer.fail(&turn.request, &failure);
                }
            }
        }
    }

    async fn prepare_files(
        &self,
        message: String,
        files: Vec<Binary>,
    ) -> Result<Result<AttachmentDraft, String>, Failure> {
        let policy = self.session.handle.policy.borrow().clone();
        let cwd = self.ctx.cwd.clone();
        let batch = tokio::task::spawn_blocking(move || files::check(files, &policy, &cwd))
            .await
            .map_err(|_| Failure::new(INTERNAL_ERROR, messages::FAILED))??;
        for (reason, label) in batch.questions {
            let title = match reason {
                ReadReason::Outside => text::OUTSIDE,
                ReadReason::Rule => text::ASK_FILE,
            };
            if !self.permission(title, &label, false).await {
                return Ok(Err(text::DECLINED.to_owned()));
            }
        }
        let mut uploads = self.session.uploads.lock().await.for_message(batch.draft);
        let policy = self.session.handle.policy.borrow().clone();
        let prepared = uploads
            .prepare(message, &policy, |body| async move {
                self.permission(text::UPLOAD, &body, true).await
            })
            .await;
        Ok(prepared.map_err(|why| {
            if why == messages::CANCELLED {
                text::DECLINED.to_owned()
            } else {
                why
            }
        }))
    }

    async fn permission(&self, title: &str, body: &str, save: bool) -> bool {
        let (kind, label) = if save {
            ("allow_always", text::ALLOW_KEY)
        } else {
            ("allow_once", text::ALLOW_FILE)
        };
        let id = new_session_id();
        let params = json!({
            "sessionId": self.id,
            "toolCall": {"toolCallId": id, "title": title, "kind":"other",
                "status":"pending", "content":[view::block(body)]},
            "options":[
                {"optionId":"cancel", "name":text::CANCEL_UPLOAD, "kind":"reject_once"},
                {"optionId":id, "name":label, "kind":kind}
            ]
        });
        let response = self.peer.request("session/request_permission", &params);
        let Ok(answer) = response.await else {
            return false;
        };
        let outcome = &answer["outcome"];
        outcome["outcome"] == "selected" && outcome["optionId"] == id
    }
}
