//! One ordered request stream per terminal host. File I/O waits off the screen loop.
//! Dropping the host cancels a pending question, including the blocking reader behind it.

use std::path::PathBuf;
use std::sync::Arc;

use naparnik_core::engine::AttachmentSender;
use naparnik_core::permissions::PermissionPolicy;
use naparnik_tui::host::{FileReply, FileRequest, HostReply};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::{Mutex, watch};

use super::{Context, Session};
use crate::attachments::{Uploads, text};

#[derive(Clone)]
pub(super) struct Worker {
    cwd: PathBuf,
    policy: watch::Receiver<PermissionPolicy>,
    uploads: Arc<Mutex<Uploads>>,
    sender: AttachmentSender,
}

pub(super) struct Channel {
    replies: UnboundedSender<HostReply>,
    requests: UnboundedSender<(FileRequest, watch::Receiver<()>)>,
    answers: watch::Sender<bool>,
    cancel: watch::Sender<()>,
}

impl Channel {
    pub(super) fn request(&self, action: FileRequest) {
        match action {
            // A stalled network drive must never hold up a command or its cancellation.
            FileRequest::Inspect(paste) => {
                let replies = self.replies.clone();
                tokio::spawn(async move {
                    let inspected = match crate::attachments::path::inspect(&paste).await {
                        Ok(name) => FileReply::Inspected { paste, name },
                        Err(_) => FileReply::InspectionTimeout(paste),
                    };
                    let _ = replies.send(HostReply::FilesForMessage(inspected));
                });
            }
            FileRequest::Answer(allow) => {
                let _ = self.answers.send(allow);
            }
            FileRequest::Cancel => {
                let _ = self.cancel.send(());
            }
            action => {
                let _ = self.requests.send((action, self.cancel.subscribe()));
            }
        }
    }
}

impl Worker {
    pub(super) fn new(ctx: &Context, session: &Session) -> Self {
        Self {
            cwd: ctx.cwd.clone(),
            policy: session.handle.policy.clone(),
            uploads: Arc::clone(&session.uploads),
            sender: session.handle.attachment_sender(),
        }
    }

    pub(super) fn start(&self, replies: &UnboundedSender<HostReply>) -> Channel {
        let (requests, mut actions) = unbounded_channel::<(FileRequest, watch::Receiver<()>)>();
        let (answers, choices) = watch::channel(false);
        let worker = self.clone();
        let channel = Channel {
            replies: replies.clone(),
            requests,
            answers,
            cancel: watch::Sender::default(),
        };
        let replies = replies.clone();
        tokio::spawn(async move {
            while let Some((action, mut cancel)) = actions.recv().await {
                let mut uploads = worker.uploads.lock().await;
                let report = tokio::select! {
                    biased;
                    () = replies.closed() => return,
                    _ = cancel.changed(), if matches!(action, FileRequest::Command(_) | FileRequest::Send { .. }) => Err(text::CANCELLED.to_owned()),
                    result = worker.perform(action, &mut uploads, &replies, &choices) => {
                        let Some(report) = result else { continue };
                        report
                    }
                };
                let draft = FileReply::Draft {
                    marks: uploads.marks(),
                    report,
                };
                if replies.send(HostReply::FilesForMessage(draft)).is_err() {
                    return;
                }
            }
        });
        channel
    }

    /// A successful submission is answered by the engine. The host updates its
    /// selection only on delivery or when the engine returns a draft.
    async fn perform(
        &self,
        action: FileRequest,
        uploads: &mut Uploads,
        replies: &UnboundedSender<HostReply>,
        choices: &watch::Receiver<bool>,
    ) -> Option<Result<Option<String>, String>> {
        let ask = |body: String| {
            // Each prompt gets its own cursor. An earlier answer cannot carry over
            // when cancellation and confirmation arrived together.
            let mut choice = choices.clone();
            choice.mark_unchanged();
            let question = HostReply::FilesForMessage(FileReply::Question(body));
            let shown = replies.send(question).is_ok();
            async move { shown && choice.changed().await.is_ok() && *choice.borrow() }
        };
        let policy = self.policy.borrow().clone();
        match action {
            FileRequest::Command(command) => {
                Some(uploads.command(command, &self.cwd, &policy, ask).await)
            }
            FileRequest::Send { message, typed } => {
                let result = uploads
                    .prepare(message, &policy, ask)
                    .await
                    .and_then(|draft| uploads.send(&self.sender, draft, typed));
                result.err().map(Err)
            }
            FileRequest::Delivered(files) => {
                uploads.delivered(&files);
                None
            }
            FileRequest::Recover => uploads.recover(&self.sender).map(|_| Ok(None)),
            FileRequest::Inspect(_) | FileRequest::Answer(_) | FileRequest::Cancel => None,
        }
    }
}
