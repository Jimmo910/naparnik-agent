//! The session's title: the model's `RenameChat` and the user's `/rename`, which wins.

use std::sync::Arc;

use naparnik_api::ConversationParams;

use super::State;
use crate::protocol::{Event, Op};
use crate::server_tools;
use crate::session::{JournalRecord, text};

impl State {
    /// `/rename`: the title is the user's from now on (until `/new`).
    pub(super) async fn rename(&mut self, title: String) {
        let new = title.clone();
        let done = text::renamed(&title);
        self.title = Some(title);
        self.title_by_user = true;
        self.sync_state();
        // Without a conversation yet the title goes with its creation.
        if let Some(conversation) = self.conversation.clone() {
            let backend = Arc::clone(&self.backend);
            let put = async move { backend.set_title(&conversation, &new).await };
            match self.race(put).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => self.warn(text::rename_failed(&e.to_string())),
                Err(_) => self.warn(text::rename_failed(text::RENAME_STOPPED)),
            }
        }
        self.emit(Event::Notice { message: done });
    }

    /// The parameters of a new conversation, with the title the user gave before it existed.
    pub(super) fn conversation_params(&self) -> ConversationParams {
        let mut params = self.config.conversation.clone();
        if self.title_by_user {
            params.title.clone_from(&self.title);
        }
        params
    }

    /// The title a `RenameChat` result gives, unless the user gave one.
    pub(super) fn server_renamed(
        &mut self,
        ok: bool,
        name: &str,
        content: Option<&str>,
        structured: Option<&str>,
    ) {
        if !ok || self.title_by_user {
            return;
        }
        if let Some(title) = server_tools::renamed_title(name, content, structured) {
            self.title = Some(title);
        }
    }
}

/// The journal's title is the user's: a `/rename` with no `/new` after it, and no `/rewind` that
/// left the conversation (to its start or to an earlier one).
pub(super) fn renamed_by_user(records: &[JournalRecord]) -> bool {
    let (mut by_user, mut conversation) = (false, None);
    for record in records {
        match record {
            JournalRecord::Event {
                event: Event::ConversationStarted { conversation_uuid },
                ..
            } => conversation = Some(conversation_uuid),
            JournalRecord::Op {
                op: Op::Rename { .. },
                ..
            } => by_user = true,
            JournalRecord::Op {
                op: Op::NewConversation,
                ..
            } => (by_user, conversation) = (false, None),
            JournalRecord::Op {
                op: Op::Rewind(request),
                ..
            } => {
                if let Some(place) = &request.to {
                    let to = place.parent.is_some().then_some(&place.conversation);
                    by_user &= to.is_some() && to == conversation;
                    conversation = to;
                }
            }
            _ => {}
        }
    }
    by_user
}
