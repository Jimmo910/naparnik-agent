//! Session-local checked selection. Only the screen callback sees a read prompt.
//! Keep the engine's readers on return so a retry reuses any accepted UUIDs.

use std::path::Path;
use std::sync::Arc;

use naparnik_api::{AttachmentStatus, attachment_filename};
use naparnik_core::config::{SystemEnv, attachment_consent::Choice};
use naparnik_core::display::sanitize;
use naparnik_core::engine::{AttachmentDraft, AttachmentSender, UploadFile};
use naparnik_core::protocol::{AttachmentMeta, Event};
use naparnik_core::session::{Journal, JournalRecord};
use naparnik_core::slash::{FileCommand, files};
use tokio::sync::{mpsc, oneshot};

use super::{Consent, Draft, PermissionPolicy, ReadAnswer, path, text, upload_reader};

pub struct Uploads {
    draft: Draft,
    question: Option<String>,
    consent: Consent,
    retry: Vec<UploadFile>,
    known: Vec<(AttachmentMeta, AttachmentStatus)>,
    shots: usize,
}

impl Uploads {
    pub fn new(consent: Consent, journal: Option<&Journal>) -> Self {
        let mut uploads = Self {
            draft: Draft::default(),
            question: None,
            consent,
            retry: Vec::new(),
            known: Vec::new(),
            shots: 0,
        };
        if let Some(journal) = journal {
            for record in &journal.records {
                if let JournalRecord::Event {
                    event: Event::UserMessage { attachments, .. },
                    ..
                } = record
                {
                    uploads.delivered(attachments);
                }
            }
        }
        uploads
    }

    pub fn is_empty(&self) -> bool {
        self.draft.files().is_empty()
    }

    pub fn marks(&self) -> Vec<String> {
        self.draft
            .files()
            .iter()
            .enumerate()
            .map(|(i, file)| files::text::mark(i, file.filename(), file.size_bytes()))
            .collect()
    }

    /// A line dialog has no editable field. Show a returned question with the marks.
    pub fn keep_question(&mut self, input: &str) {
        if !input.trim().is_empty() {
            self.question = Some(input.to_owned());
        }
    }

    pub fn summary(&self) -> String {
        if self.draft.files().is_empty() {
            return text::NO_FILES.to_owned();
        }
        let mut summary = format!("{}\n{}", text::NEXT, self.marks().join("  "));
        if let Some(question) = &self.question {
            summary.push('\n');
            summary.push_str(&sanitize(question));
        }
        summary
    }

    fn list(&self) -> String {
        let mut lines = vec![self.summary(), text::KNOWN.to_owned()];
        for (i, (meta, status)) in self.known.iter().enumerate() {
            let mark = files::text::mark(i, attachment_filename(&meta.filename), meta.size_bytes);
            lines.push(format!(
                "{mark} · {} · {}",
                sanitize(&meta.uuid),
                text::status(status)
            ));
        }
        if self.known.is_empty() {
            lines.push(text::NO_FILES.to_owned());
        }
        lines.push(text::LIMITS.to_owned());
        lines.join("\n")
    }

    fn remember(&mut self, meta: AttachmentMeta, status: AttachmentStatus) {
        if let Some(slot) = self
            .known
            .iter_mut()
            .find(|(file, _)| file.uuid == meta.uuid)
        {
            *slot = (meta, status);
        } else {
            self.known.push((meta, status));
        }
    }

    pub fn clear(&mut self) {
        self.question = None;
        self.retry.clear();
        self.draft = Draft::default();
    }

    pub fn delivered(&mut self, files: &[AttachmentMeta]) {
        if !files.is_empty() {
            self.clear();
            for file in files {
                self.remember(file.clone(), AttachmentStatus::Ready);
            }
        }
    }

    pub fn recover(&mut self, sender: &AttachmentSender) -> Option<String> {
        let draft = sender.take()?;
        for file in draft.files.iter().filter_map(UploadFile::uploaded) {
            self.remember(
                AttachmentMeta {
                    uuid: file.uuid.clone(),
                    filename: file.filename.clone(),
                    size_bytes: file.size_bytes,
                    kind: file.kind,
                },
                file.status.clone(),
            );
        }
        self.retry = draft.files;
        Some(draft.text)
    }

    /// The caller supplies a fresh answer for each question. A caller without a
    /// terminal can always decline, including when consent is already saved.
    pub async fn command<F: Future<Output = bool>>(
        &mut self,
        command: FileCommand,
        cwd: &Path,
        policy: &PermissionPolicy,
        ask: impl FnMut(String) -> F,
    ) -> Result<Option<String>, String> {
        match command {
            FileCommand::Add(input) => self.add_path(cwd, &input, policy, ask).await?,
            FileCommand::Pick => return Err(text::BAD_PATH.to_owned()),
            FileCommand::Clipboard => {
                self.shots += 1;
                let name = text::shot(self.shots);
                let bytes = crate::clipboard::picture(&SystemEnv, &name).await?;
                self.draft
                    .add_picture(&name, bytes)
                    .map_err(|e| e.to_string())?;
            }
            FileCommand::Clear => self.clear(),
            FileCommand::Remove(index) if index < self.draft.files().len() => {
                self.draft.remove(index);
                if self.is_empty() {
                    self.question = None;
                }
                if index < self.retry.len() {
                    self.retry.remove(index);
                }
            }
            FileCommand::Remove(_) | FileCommand::BadNumber => return Err(text::DETACH.to_owned()),
            FileCommand::BadList => return Err(text::LIST.to_owned()),
            FileCommand::List => return Ok(Some(self.list())),
            FileCommand::Forget => {
                let consent = self.consent.clone();
                blocking(move || consent.withdraw().map_err(|e| e.to_string())).await?;
                return Ok(Some(text::FORGOTTEN.to_owned()));
            }
        }
        Ok(None)
    }

    async fn add_path<F: Future<Output = bool>>(
        &mut self,
        cwd: &Path,
        input: &str,
        policy: &PermissionPolicy,
        mut ask: impl FnMut(String) -> F,
    ) -> Result<(), String> {
        let mut draft = self.draft.clone();
        let (cwd, policy, input) = (cwd.to_owned(), policy.clone(), input.to_owned());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let read = tokio::task::spawn_blocking(move || {
            let path = path::resolve(&input)?;
            draft
                .add_file(&policy, &cwd, &path, |prompt| {
                    let (answer, reply) = oneshot::channel();
                    if tx.send((prompt.for_screen().to_owned(), answer)).is_ok()
                        && matches!(reply.blocking_recv(), Ok(true))
                    {
                        ReadAnswer::AllowOnce
                    } else {
                        ReadAnswer::Cancel
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok::<_, String>(draft)
        });
        while let Some((screen, answer)) = rx.recv().await {
            let _ = answer.send(ask(screen).await);
        }
        self.draft = read.await.map_err(|_| text::FAILED.to_owned())??;
        Ok(())
    }

    pub async fn prepare<F: Future<Output = bool>>(
        &mut self,
        message: String,
        policy: &PermissionPolicy,
        mut ask: impl FnMut(String) -> F,
    ) -> Result<AttachmentDraft, String> {
        if message.trim().is_empty() || self.draft.files().is_empty() {
            return Err(files::text::QUESTION.to_owned());
        }
        let consent = self.consent.clone();
        if !blocking(move || consent.is_granted().map_err(|e| e.to_string())).await? {
            let question = self
                .consent
                .question(self.draft.files())
                .ok_or(text::FAILED)?;
            if !ask(question.text().to_owned()).await {
                return Err(text::CANCELLED.to_owned());
            }
            let consent = self.consent.clone();
            let draft = self.draft.clone();
            blocking(move || {
                let question = consent.question(draft.files()).ok_or(text::FAILED)?;
                question.answer(Choice::Allow).map_err(|e| e.to_string())
            })
            .await?;
        }
        let (draft, consent, policy) = (self.draft.clone(), self.consent.clone(), policy.clone());
        blocking(move || {
            draft
                .preflight(&policy, &consent)
                .map_err(|e| e.to_string())
        })
        .await?;
        let mut readers = std::mem::take(&mut self.retry);
        for file in &self.draft.files()[readers.len()..] {
            let open = upload_reader(Arc::clone(file), self.consent.clone());
            readers.push(UploadFile::new(file.filename(), file.size_bytes(), open));
        }
        Ok(AttachmentDraft::new(message, readers))
    }

    pub fn send(
        &mut self,
        sender: &AttachmentSender,
        draft: AttachmentDraft,
        typed: Option<String>,
    ) -> Result<(), String> {
        sender.submit(draft, typed).map_err(|returned| {
            self.retry = returned.files;
            files::text::BUSY.to_owned()
        })
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| text::FAILED.to_owned())?
}
