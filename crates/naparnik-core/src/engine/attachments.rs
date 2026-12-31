//! Explicit, single-message submissions. Only a wake-up crosses the op channel.

mod delivery;
mod text;
mod upload;

use std::io::Cursor;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use naparnik_api::{ApiError, Attachment, AttachmentRef, ErrorKind};

use super::{EngineHandle, State, Stop};
use crate::permissions::PermissionPolicy;
use crate::protocol::{AttachmentMeta, Event, Op};
use crate::session::{Journal, JournalRecord};

type Snapshot = Cursor<Arc<[u8]>>;
type Open = dyn Fn(&PermissionPolicy) -> Result<Snapshot, String> + Send + Sync;

/// The reader rechecks access and consent for a checked snapshot. Return only
/// a safe user-facing refusal, never a local path or a raw I/O error.
pub struct UploadFile {
    filename: String,
    size: u64,
    open: Arc<Open>,
    owner: Weak<Mutex<Slot>>,
    uploaded: Option<Attachment>,
}

impl UploadFile {
    pub fn new(
        filename: &str,
        size: u64,
        open: impl Fn(&PermissionPolicy) -> Result<Snapshot, String> + Send + Sync + 'static,
    ) -> Self {
        let name = filename.rsplit(['/', '\\']).next().unwrap_or_default();
        let name = match name.as_bytes() {
            [letter, b':', ..] if letter.is_ascii_alphabetic() => &name[2..],
            _ => name,
        };
        Self {
            filename: name.to_owned(),
            size,
            open: Arc::new(open),
            owner: Weak::new(),
            uploaded: None,
        }
    }

    pub fn filename(&self) -> &str {
        &self.filename
    }

    pub fn size_bytes(&self) -> u64 {
        self.size
    }

    pub fn uploaded(&self) -> Option<&Attachment> {
        self.uploaded.as_ref()
    }
}

/// Kept outside Op, Event and the journal, including on failure.
pub struct AttachmentDraft {
    pub text: String,
    pub files: Vec<UploadFile>,
}

impl AttachmentDraft {
    pub fn new(text: String, files: Vec<UploadFile>) -> Self {
        Self { text, files }
    }

    fn metadata(&self) -> Vec<AttachmentMeta> {
        let mut files = Vec::<AttachmentMeta>::new();
        for file in self.files.iter().filter_map(UploadFile::uploaded) {
            if !files.iter().any(|f| f.uuid == file.uuid) {
                files.push(AttachmentMeta {
                    uuid: file.uuid.clone(),
                    filename: file.filename.clone(),
                    size_bytes: file.size_bytes,
                    kind: file.kind,
                });
            }
        }
        files
    }
}

impl std::fmt::Debug for AttachmentDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentDraft")
            .field("count", &self.files.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
enum Slot {
    #[default]
    Empty,
    Pending(AttachmentDraft, Option<String>),
    Sending,
    Returned(AttachmentDraft),
}

#[derive(Clone, Debug, Default)]
pub(super) struct Inbox(Arc<Mutex<Slot>>);

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn begin(&self) -> Option<(AttachmentDraft, Option<String>)> {
        let mut slot = self.lock();
        if matches!(*slot, Slot::Pending(..))
            && let Slot::Pending(draft, typed) = std::mem::replace(&mut *slot, Slot::Sending)
        {
            return Some((draft, typed));
        }
        None
    }

    pub(super) fn clear_returned(&self) {
        let mut slot = self.lock();
        if matches!(*slot, Slot::Returned(_)) {
            *slot = Slot::Empty;
        }
    }
}

/// The terminal host prepares uploads off the event loop. It never owns the event receiver.
#[derive(Clone)]
pub struct AttachmentSender {
    ops: tokio::sync::mpsc::UnboundedSender<Op>,
    attachments: Inbox,
}

impl EngineHandle {
    pub fn attachment_sender(&self) -> AttachmentSender {
        AttachmentSender {
            ops: self.ops.clone(),
            attachments: self.attachments.clone(),
        }
    }

    pub fn submit_attachments(&self, draft: AttachmentDraft) -> Result<(), AttachmentDraft> {
        self.attachment_sender().submit(draft, None)
    }

    pub fn take_attachment_draft(&self) -> Option<AttachmentDraft> {
        self.attachment_sender().take()
    }

    /// The draft was submitted and has not yet been delivered or returned.
    pub fn sending_attachments(&self) -> bool {
        matches!(*self.attachments.lock(), Slot::Pending(..) | Slot::Sending)
    }
}

impl AttachmentSender {
    /// Call only between turns, after checking the full selection and obtaining consent.
    /// A busy inbox or closed engine returns the submitted draft immediately.
    pub fn submit(
        &self,
        mut draft: AttachmentDraft,
        typed: Option<String>,
    ) -> Result<(), AttachmentDraft> {
        let mut slot = self.attachments.lock();
        if !matches!(*slot, Slot::Empty) || self.ops.send(Op::SubmitAttachments).is_err() {
            return Err(draft);
        }
        let owner = Arc::downgrade(&self.attachments.0);
        for file in &mut draft.files {
            if !file.owner.ptr_eq(&owner) {
                // A different engine may use another service or key.
                file.uploaded = None;
                file.owner = owner.clone();
            }
        }
        *slot = Slot::Pending(draft, typed);
        Ok(())
    }

    /// A retry is always a new explicit submission.
    pub fn take(&self) -> Option<AttachmentDraft> {
        let mut slot = self.attachments.lock();
        if matches!(*slot, Slot::Returned(_))
            && let Slot::Returned(draft) = std::mem::take(&mut *slot)
        {
            return Some(draft);
        }
        None
    }
}

#[derive(Default)]
pub(super) struct Files {
    pub(super) inbox: Inbox,
    draft: Option<AttachmentDraft>,
    uncertain: bool,
    pub(super) history: FileHistory,
}

impl Files {
    pub(super) fn new(history: FileHistory) -> Self {
        Self {
            history,
            ..Self::default()
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn references(&self) -> Vec<AttachmentRef> {
        self.draft
            .iter()
            .flat_map(AttachmentDraft::metadata)
            .map(|file| AttachmentRef { uuid: file.uuid })
            .collect()
    }
}

/// Message numbers count all user events, including the ones later rewound.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct FileHistory {
    next: usize,
    marks: Vec<(usize, String, String)>,
}

impl FileHistory {
    pub(super) fn restore(journal: &Journal) -> Self {
        let mut history = Self::default();
        let mut conversation = None;
        for record in &journal.records {
            match record {
                JournalRecord::Event {
                    event: Event::ConversationStarted { conversation_uuid },
                    ..
                } => conversation = Some(conversation_uuid.clone()),
                JournalRecord::Event {
                    event: Event::UserMessage { attachments, .. },
                    ..
                } => history.add(conversation.as_deref(), attachments),
                JournalRecord::Op {
                    op: Op::NewConversation,
                    ..
                } => conversation = None,
                JournalRecord::Op {
                    op: Op::Rewind(request),
                    ..
                } if request.to.is_some() => {
                    history.rewind(request.message);
                    conversation = request
                        .to
                        .as_ref()
                        .and_then(crate::rewind::Place::conversation);
                }
                _ => {}
            }
        }
        history
    }

    fn add(&mut self, conversation: Option<&str>, files: &[AttachmentMeta]) {
        if let Some(chat) = conversation {
            for file in files {
                self.marks
                    .push((self.next, chat.to_owned(), file.uuid.clone()));
            }
        }
        self.next += 1;
    }

    pub(super) fn rewind(&mut self, message: usize) {
        self.marks.retain(|(n, _, _)| *n < message);
    }

    pub(super) fn has_files(&self, conversation: &str) -> bool {
        self.marks.iter().any(|(_, chat, _)| chat == conversation)
    }

    pub(super) fn contains(&self, conversation: Option<&str>, id: &str) -> bool {
        self.marks
            .iter()
            .any(|(_, chat, file)| Some(chat.as_str()) == conversation && file == id)
    }
}

impl State {
    pub(super) async fn attachment_turn(&mut self) {
        if let Some((draft, typed)) = self.files.inbox.begin() {
            self.steer.typed = typed;
            let input = draft.text.clone();
            self.files.draft = Some(draft);
            self.files.uncertain = false;
            self.turn(input).await;
        }
    }

    pub(super) fn refuse_busy_draft(&self) {
        if let Some((draft, _)) = self.files.inbox.begin() {
            *self.files.inbox.lock() = Slot::Returned(draft);
            self.warn(text::BUSY.to_owned());
        }
    }

    pub(super) fn return_draft(&mut self) {
        if let Some(draft) = self.files.draft.take() {
            let uploaded = draft.metadata();
            *self.files.inbox.lock() = Slot::Returned(draft);
            self.emit(Event::Notice {
                message: text::returned(&uploaded, self.files.uncertain),
            });
        }
    }

    pub(super) fn user_message(&mut self, text: String, attachments: Vec<AttachmentMeta>) {
        self.files
            .history
            .add(self.conversation.as_deref(), &attachments);
        self.emit(Event::UserMessage { text, attachments });
    }

    pub(super) fn confirm_files(&mut self) {
        if let Some(draft) = self.files.draft.take() {
            *self.files.inbox.lock() = Slot::Empty;
            let files = draft.metadata();
            self.user_message(draft.text, files);
            if let Some(conversation) = self.conversation.clone() {
                self.rewind_point(&conversation);
            }
        }
    }
}

fn failure(kind: ErrorKind, message: String) -> Stop {
    Stop::Api(ApiError::AttachmentMessage {
        kind,
        message,
        rate_limit: None,
    })
}

/// Keep the safe, recorded explanation separate from the live retry advice.
fn refusal(error: &ApiError, name: Option<&str>, message: String) -> Stop {
    let mut rate_limit = error.rate_limit();
    if let Some(limit) = &mut rate_limit {
        limit.filename = name.map(str::to_owned);
    }
    Stop::Api(ApiError::AttachmentMessage {
        kind: error.kind(),
        message,
        rate_limit,
    })
}

fn valid_uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
