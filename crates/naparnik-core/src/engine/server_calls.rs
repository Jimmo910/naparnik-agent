//! `accepted` or `rejected` for a call of one of the server's own tools.

use naparnik_api::{ApiError, ToolCall, ToolStatus};

use super::recover::Sent;
use super::{State, Stop, ToolQuestion, TurnStats, server_summary};
use crate::protocol::{ApprovalKind, Decision, Event, ToolKind};
use crate::refusal::Note;
use crate::server_tools::decision::Decision as ServerDecision;
use crate::{model_text, server_tools, text};

impl State {
    /// These HTTP refusals precede execution. A lost connection or a server error is ambiguous.
    pub(super) fn check_approval_refusal(&mut self, sent: &Sent, error: &ApiError) {
        if matches!(error.status(), Some(401..=403 | 422)) {
            for id in sent.accepted_under(self.leaf.as_ref()) {
                self.finish(
                    &id,
                    ToolStatus::Rejected,
                    Some(model_text::APPROVAL_REFUSED.to_owned()),
                    (Some(text::APPROVAL_REFUSED.to_owned()), false),
                );
            }
        }
    }

    pub(super) async fn decide_server(
        &mut self,
        call: &ToolCall,
        stats: &mut TurnStats,
    ) -> Result<(), Stop> {
        self.emit(Event::ToolCallStarted {
            call_id: call.id.clone(),
            name: call.name.clone(),
            summary: server_summary(call),
            kind: ToolKind::Server,
        });
        if call.name == server_tools::RENAME_CHAT && self.title_by_user {
            self.keep_title(&call.id);
            return Ok(());
        }
        let resource = server_tools::resource_tool(&call.name);
        let route = if resource {
            let attached =
                server_tools::resource_uuid(&call.name, &call.arguments).is_some_and(|id| {
                    self.files
                        .history
                        .contains(self.conversation.as_deref(), &id)
                });
            self.server.resource(attached)
        } else {
            self.server.decide(&self.policy, &call.name)
        };
        if route == ServerDecision::Reject {
            self.reject(&call.id, Note::NonInteractive.texts(), stats);
            return Ok(());
        }
        if let Some(refusal) = self.server_hook_refusal(call).await? {
            self.reject(&call.id, refusal, stats);
            return Ok(());
        }
        if route == ServerDecision::Accept {
            stats.at_dispatch.push(call.clone());
            return Ok(());
        }
        self.finish_server(call, route, stats).await
    }

    /// Decide calls covered by the confirmations switch when the results are ready.
    /// Each hook and each final decision contributes once to the turn.
    pub(super) async fn decide_at_dispatch(&mut self, stats: &mut TurnStats) -> Result<(), Stop> {
        let mut waiting = std::mem::take(&mut stats.at_dispatch).into_iter();
        while let Some(call) = waiting.next() {
            self.race(std::future::ready(())).await?;
            let route = self.server.decide(&self.policy, &call.name);
            if route == ServerDecision::Accept {
                self.accept(&call.id, stats);
                for other in waiting {
                    self.accept(&other.id, stats);
                }
                self.started.dispatch();
                break;
            }
            self.finish_server(&call, route, stats).await?;
        }
        Ok(())
    }

    async fn finish_server(
        &mut self,
        call: &ToolCall,
        route: ServerDecision,
        stats: &mut TurnStats,
    ) -> Result<(), Stop> {
        if route == ServerDecision::Reject {
            self.reject(&call.id, Note::NonInteractive.texts(), stats);
            return Ok(());
        }
        if self.server.accept_after_hooks(route) {
            self.accept(&call.id, stats);
            return Ok(());
        }
        let summary = server_summary(call);
        if let ServerDecision::Limit(limit) = route {
            // The in-a-row limit: continue (the answer resets the count) or stop the turn.
            let decision = self
                .ask(
                    Some(call.id.clone()),
                    ToolQuestion {
                        reason: Some(text::server_limit(limit)),
                        ..ToolQuestion::new(ApprovalKind::ServerToolLimit, summary)
                    },
                )
                .await?;
            if decision.allows() {
                self.accept(&call.id, stats);
                return Ok(());
            }
            stats.denied += 1;
            stats.stopped = true;
            return Err(Stop::Declined(Note::ServerLimit));
        }
        let can_remember = !server_tools::resource_tool(&call.name) && self.server.can_remember();
        let mut question = ToolQuestion::new(ApprovalKind::ServerTool, summary);
        question.always = can_remember.then(|| call.name.clone());
        let decision = self.ask(Some(call.id.clone()), question).await?;
        if can_remember && decision == Decision::AllowAlways {
            self.server.remember(call.name.clone());
        }
        if decision.allows() {
            self.accept(&call.id, stats);
        } else {
            let comment = decision.into_comment();
            self.reject(&call.id, Note::user_comment(comment), stats);
        }
        Ok(())
    }

    /// Result packets can omit the name. Check the calls of this batch too,
    /// before forwarding any content to the title or the journal.
    pub(super) fn server_result(
        &mut self,
        ok: bool,
        call_id: &str,
        name: &str,
        content: Option<&str>,
        structured: Option<&str>,
    ) -> String {
        if server_tools::resource_tool(name)
            || self.reported.calls.iter().any(|call| {
                (call.id == call_id || call_id.is_empty())
                    && server_tools::resource_tool(&call.name)
            })
        {
            return String::new();
        }
        self.server_renamed(ok, name, content, structured);
        server_tools::result_summary(name, content)
    }

    /// `RenameChat` after the user's `/rename`: refused, so the server's title stays too. Not
    /// counted as a denied call: nobody was asked and nothing of the task was held back.
    fn keep_title(&mut self, call_id: &str) {
        let model = Some(model_text::TITLE_IS_THE_USERS.to_owned());
        let screen = (Some(crate::session::text::TITLE_KEPT.to_owned()), false);
        self.finish(call_id, ToolStatus::Rejected, model, screen);
    }
}
