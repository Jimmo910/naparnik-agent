//! The user's messages for a running turn ([`crate::queue`]).

use naparnik_api::{OutgoingMessage, ToolCall, ToolContent, ToolStatus};

use super::{Planned, Run, State, Stop, TurnStats, server_summary};
use crate::prompts::typed_words;
use crate::protocol::{Event, ToolKind};
use crate::queue::{self, Message, MessageQueue};
use crate::session::UnconfirmedCall;
use crate::tool::{ToolContext, belongs_to_mcp};
use crate::{model_text, text};

#[derive(Debug, Default)]
pub(super) struct Steer {
    pub(super) queue: MessageQueue,
    /// Taken from the queue, not yet accepted by the server.
    taken: Vec<Message>,
    /// [`Op::Typed`](crate::protocol::Op::Typed) of the message that is sent next or right now.
    pub(super) typed: Option<String>,
    /// The last message the hooks ran for and what they said, until it is answered: the same text
    /// sent next is the same message, sent again.
    hooked: Option<(String, String)>,
    /// Results to mention on this branch until a user message is committed.
    pub(super) refused: Vec<UnconfirmedCall>,
}

impl Steer {
    /// What the hooks said about the message `input` when it was sent before.
    pub(super) fn hooked(&self, input: &str) -> Option<String> {
        let (message, said) = self.hooked.as_ref()?;
        (message == input).then(|| said.clone())
    }

    pub(super) fn keep_hooked(&mut self, input: &str, said: &str) {
        self.hooked = Some((input.to_owned(), said.to_owned()));
    }

    /// The words of the message `input` of an op that the user typed.
    pub(super) fn typed_in(&mut self, input: &str) -> String {
        self.typed.take().unwrap_or_else(|| typed_words(input))
    }

    /// The turn ended before the server took these: they are the user's again.
    pub(super) fn put_back(&mut self) {
        self.queue.put_back(std::mem::take(&mut self.taken));
    }
}

impl State {
    /// Answers the calls of the message `parent` and brings the model the messages that wait.
    /// The only place that decides how a message gets into a running turn: the results are stored
    /// without an answer (`no_generate`), and the messages follow as an ordinary user message under
    /// them, which the model answers (`docs/NAPARNIK_API.md` §5, "Сообщение посреди хода").
    ///
    /// An `accepted` server call runs only in the stream that goes on with the answer, so with one
    /// among the results the messages wait for the next round.
    pub(super) async fn answer_calls(
        &mut self,
        conversation: &str,
        parent: String,
        results: Vec<ToolContent>,
    ) -> Result<(), Stop> {
        let accepted = results.iter().any(|r| r.status == ToolStatus::Accepted);
        let message = OutgoingMessage::tool_results(parent, results);
        if !accepted && !self.closing {
            self.steer.taken = self.steer.queue.take_messages();
        }
        if self.steer.taken.is_empty() {
            return self.exchange(conversation, message, None).await;
        }
        let input = queue::text_of(&self.steer.taken);
        let typed = queue::typed_in(&self.steer.taken);
        self.exchange(conversation, message.without_generation(), None)
            .await?;
        let added = self.behind_message(&input, &typed).await?;
        self.send_hooked(conversation, &input, Some(model_text::STEER_NOTE), &added)
            .await
    }

    /// Sends the user's `input`, with the preamble and the notes that are due and `note` in front and
    /// `added` of [`Self::behind_message`] behind, and reads the answer.
    pub(super) async fn send_hooked(
        &mut self,
        conversation: &str,
        input: &str,
        note: Option<&str>,
        added: &str,
    ) -> Result<(), Stop> {
        let preamble = self.prefix(input);
        let refused = super::gone::model_text::note(&self.steer.refused);
        let parts: Vec<&str> = preamble
            .as_deref()
            .into_iter()
            .chain(refused.as_deref())
            .chain(note)
            .collect();
        let before = (!parts.is_empty()).then(|| parts.join("\n\n"));
        let content = self.compose(before.as_deref(), input) + added;
        let registry = self.tools.clone();
        let (tools, offered) = self.race(registry.for_message()).await?;
        self.offered = offered;
        let parent = self.leaf.clone();
        let message = OutgoingMessage::user(parent.clone(), content, tools);
        let message = if note.is_none() {
            message.with_attachments(self.files.references())
        } else {
            message
        };
        let result = self.exchange(conversation, message, None).await;
        let unanswered = match &result {
            Err(Stop::Api(_)) => true,
            // The user stopped it before the server had stored it.
            Err(Stop::Interrupted) => self.leaf == parent,
            Ok(()) | Err(Stop::Declined(_)) => false,
        };
        if !unanswered {
            self.steer.hooked = None;
        }
        result
    }

    pub(super) async fn plan_calls(
        &mut self,
        calls: &[ToolCall],
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<(Vec<Run>, Vec<Planned>), Stop> {
        let mut ids = std::collections::HashSet::new();
        let repeated =
            self.config.agent_parent.is_some() && calls.iter().any(|call| !ids.insert(&call.id));
        let (mut parallel, mut in_order) = (Vec::new(), Vec::new());
        for call in calls {
            // The agent report pairs start and finish by id. Even a refusal
            // during approval must finish before the next command starts.
            if repeated
                && call.name == "run_command"
                && let Some(tool) = self.tools.get(&call.name)
            {
                in_order.push(Planned::Later(call.clone(), tool));
                continue;
            }
            match self.plan_call(call, ctx, stats).await? {
                Some(Planned::Allowed(run)) if run.parallel => parallel.push(run),
                planned => in_order.extend(planned),
            }
        }
        Ok((parallel, in_order))
    }

    /// Use the current implementation of the name sent with the message. A tool that
    /// temporarily stops offering itself can explain why (for example, a sign-in is due).
    async fn plan_call(
        &mut self,
        call: &ToolCall,
        ctx: &ToolContext,
        stats: &mut TurnStats,
    ) -> Result<Option<Planned>, Stop> {
        if let Some(tool) = self.tools.get(&call.name) {
            return self.plan_client(call, tool, ctx, stats).await;
        }
        if let Some(tool) = self.offered.get(&call.name) {
            if !tool.offered() {
                return self.plan_client(call, tool, ctx, stats).await;
            }
        } else if !belongs_to_mcp(&call.name) {
            self.decide_server(call, stats).await?;
            return Ok(None);
        }
        self.emit(Event::ToolCallStarted {
            call_id: call.id.clone(),
            name: call.name.clone(),
            summary: server_summary(call),
            kind: ToolKind::Client,
        });
        self.finish(
            &call.id,
            ToolStatus::Error,
            Some(model_text::TOOL_GONE.to_owned()),
            (Some(text::TOOL_GONE.to_owned()), false),
        );
        Ok(None)
    }

    /// The server took a user message: with it, the ones from the queue.
    pub(super) fn steered(&mut self) {
        self.steer.refused.clear();
        for message in std::mem::take(&mut self.steer.taken) {
            let text = message.text;
            self.user_message(text, Vec::new());
        }
    }
}
